package tsbridge

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
)

type mockDialer struct {
	dialTarget string
	listenAddr string
}

func (m *mockDialer) Dial(ctx context.Context, _ string) (net.Conn, error) {
	var d net.Dialer
	return d.DialContext(ctx, "tcp", m.dialTarget)
}

func (m *mockDialer) Listen(_ uint16) (net.Listener, error) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err == nil {
		m.listenAddr = ln.Addr().String()
	}
	return ln, err
}

// newTestController is a Controller over a dialer of the test's own, with no node.
func newTestController(out io.Writer, dialer Dialer) *Controller {
	c := newController(out, func(string, ...any) {})
	c.dialer = dialer
	return c
}

func TestValidateDialTargetEnforcesTailnetSSRFGuard(t *testing.T) {
	allowed := map[string]struct{}{
		"100.88.1.2:55123": {},
	}
	valid := []string{
		"100.64.0.1:44330",
		"100.127.255.254:44330",
		"[fd7a:115c:a1e0::1]:44330",
		"icebow-rockymac.tail1234.ts.net:44330",
		"100.88.1.2:55123",
	}
	for _, target := range valid {
		if _, err := validateDialTarget(target, DefaultIcebowPort, allowed, ""); err != nil {
			t.Fatalf("expected %q to be valid, got %v", target, err)
		}
	}

	rejected := []string{
		"100.64.0.1:22",
		"100.64.0.1:80",
		"100.64.0.1:5432",
		"192.168.1.10:44330",
		"127.0.0.1:44330",
		"8.8.8.8:44330",
		"example.com:44330",
		"evil.ts.net.attacker.com:44330",
		"icebow-rockymac.tail1234.ts.net:22",
		"100.63.255.255:44330",
		"100.128.0.1:44330",
		"[fd7a:115c:a1e0::1%en0]:44330",
		"[::ffff:192.168.1.10]:44330",
	}
	for _, target := range rejected {
		if _, err := validateDialTarget(target, DefaultIcebowPort, allowed, ""); err == nil {
			t.Fatalf("expected %q to be rejected", target)
		}
	}

	// IPv4-mapped IPv6 tailnet address must canonicalize to unmapped IPv4.
	canon, host, port, err := CanonicalizeTailnetTarget("[::ffff:100.64.0.1]:44330", "")
	if err != nil || canon != "100.64.0.1:44330" || host != "100.64.0.1" || port != 44330 {
		t.Fatalf("unexpected canonicalization: canon=%q host=%q port=%d err=%v", canon, host, port, err)
	}

	// Headscale custom MagicDNS suffix must be accepted when supplied.
	canon, _, _, err = CanonicalizeTailnetTarget("Icebow-Mac.headscale.example.internal.:44330", "headscale.example.internal")
	if err != nil || canon != "icebow-mac.headscale.example.internal:44330" {
		t.Fatalf("expected Headscale suffix match, got canon=%q err=%v", canon, err)
	}
	if _, _, _, err := CanonicalizeTailnetTarget("evil.other.internal:44330", "headscale.example.internal"); err == nil {
		t.Fatal("expected non-matching Headscale domain to be rejected")
	}
	if isLoopbackBindAddr("0.0.0.0:12345") || !isLoopbackBindAddr("127.0.0.1:0") || !isLoopbackBindAddr("[::1]:0") {
		t.Fatal("unexpected loopback bind addr classification")
	}
}

func TestDialSocketAuthTokenAndPipingAndWatchdog(t *testing.T) {
	// Echo backend that mockDialer connects to.
	echoLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer echoLn.Close()
	go func() {
		for {
			c, err := echoLn.Accept()
			if err != nil {
				return
			}
			go func(conn net.Conn) {
				defer conn.Close()
				_, _ = io.Copy(conn, conn)
			}(c)
		}
	}()

	dir, err := os.MkdirTemp("/tmp", "icebow-ts-*")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	sockPath := filepath.Join(dir, "dial.sock")
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()

	ctrl := newTestController(outW, &mockDialer{dialTarget: echoLn.Addr().String()})
	done := make(chan struct{})
	go func() {
		ctrl.Run(inR)
		close(done)
	}()

	outScan := bufio.NewScanner(outR)
	send := func(req ControlRequest) ControlResponse {
		t.Helper()
		raw, _ := json.Marshal(req)
		if _, err := inW.Write(append(raw, '\n')); err != nil {
			t.Fatal(err)
		}
		if !outScan.Scan() {
			t.Fatalf("expected response, scanner err: %v", outScan.Err())
		}
		var resp ControlResponse
		if err := json.Unmarshal(outScan.Bytes(), &resp); err != nil {
			t.Fatal(err)
		}
		return resp
	}

	token := "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
	resp := send(ControlRequest{
		ID:         1,
		Op:         "start",
		DialListen: "unix:" + sockPath,
		DialToken:  token,
		IcebowPort: DefaultIcebowPort,
	})
	if !resp.OK || resp.DialAddr != "unix:"+sockPath {
		t.Fatalf("unexpected start response: %+v", resp)
	}

	// Wrong token must fail.
	badConn, err := net.Dial("unix", sockPath)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = badConn.Write([]byte(`{"token":"wrong","addr":"100.64.0.1:44330"}` + "\n"))
	var badResp dialResponse
	if err := json.NewDecoder(badConn).Decode(&badResp); err != nil || badResp.OK {
		t.Fatalf("expected unauthorized error, got err=%v resp=%+v", err, badResp)
	}
	_ = badConn.Close()

	// Disallowed port must fail (SSRF guard).
	ssrfConn, err := net.Dial("unix", sockPath)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = ssrfConn.Write([]byte(`{"token":"` + token + `","addr":"100.64.0.1:22"}` + "\n"))
	var ssrfResp dialResponse
	if err := json.NewDecoder(ssrfConn).Decode(&ssrfResp); err != nil || ssrfResp.OK {
		t.Fatalf("expected SSRF rejection, got err=%v resp=%+v", err, ssrfResp)
	}
	_ = ssrfConn.Close()

	// Valid token + tailnet Icebow port must pipe bidirectionally.
	goodConn, err := net.Dial("unix", sockPath)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = goodConn.Write([]byte(`{"token":"` + token + `","addr":"100.64.0.1:44330"}` + "\n"))
	br := bufio.NewReader(goodConn)
	line, err := br.ReadBytes('\n')
	if err != nil {
		t.Fatal(err)
	}
	var okResp dialResponse
	if err := json.Unmarshal(line, &okResp); err != nil || !okResp.OK {
		t.Fatalf("expected ok dial response, got err=%v resp=%+v", err, okResp)
	}
	msg := []byte("hello-over-tsnet")
	if _, err := goodConn.Write(msg); err != nil {
		t.Fatal(err)
	}
	buf := make([]byte, len(msg))
	if _, err := io.ReadFull(br, buf); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(buf, msg) {
		t.Fatalf("echo mismatch: got %q", buf)
	}
	_ = goodConn.Close()

	// Closing stdin must trigger watchdog shutdown and remove dial.sock.
	_ = inW.Close()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		t.Fatal("controller did not exit on stdin EOF")
	}
	if _, err := os.Stat(sockPath); !os.IsNotExist(err) {
		t.Fatalf("expected dial.sock to be removed on shutdown, stat err=%v", err)
	}
}

func TestInboundListenForwardingAuthenticatesWithToken(t *testing.T) {
	forwardLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer forwardLn.Close()

	received := make(chan string, 1)
	go func() {
		conn, err := forwardLn.Accept()
		if err != nil {
			return
		}
		defer conn.Close()
		br := bufio.NewReader(conn)
		hdrLine, err := br.ReadString('\n')
		if err != nil {
			return
		}
		var hdr forwardHeader
		if err := json.Unmarshal([]byte(hdrLine), &hdr); err != nil {
			return
		}
		payload, _ := io.ReadAll(io.LimitReader(br, 64))
		received <- hdr.Token + "|" + strings.TrimSpace(string(payload))
	}()

	mock := &mockDialer{}
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()
	ctrl := newTestController(outW, mock)
	done := make(chan struct{})
	go func() {
		ctrl.Run(inR)
		close(done)
	}()

	outScan := bufio.NewScanner(outR)
	raw, _ := json.Marshal(ControlRequest{
		ID:           1,
		Op:           "listen",
		Port:         DefaultIcebowPort,
		ForwardAddr:  "tcp:" + forwardLn.Addr().String(),
		ForwardToken: "fwd-secret-123",
	})
	_, _ = inW.Write(append(raw, '\n'))
	if !outScan.Scan() {
		t.Fatal("missing listen response")
	}
	var resp ControlResponse
	if err := json.Unmarshal(outScan.Bytes(), &resp); err != nil || !resp.OK {
		t.Fatalf("unexpected listen response: %+v", resp)
	}

	// Simulate an inbound tailnet peer connecting to the mock tsnet listener.
	peer, err := net.Dial("tcp", mock.listenAddr)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = peer.Write([]byte("ping-from-tailnet"))
	_ = peer.Close()

	select {
	case got := <-received:
		if got != "fwd-secret-123|ping-from-tailnet" {
			t.Fatalf("unexpected forwarded data: %q", got)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("timed out waiting for forwarded inbound connection")
	}

	_ = inW.Close()
	<-done
}

func TestControllerPeersOpAndAllowlistedRexPort(t *testing.T) {
	echoLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer echoLn.Close()
	go func() {
		for {
			c, err := echoLn.Accept()
			if err != nil {
				return
			}
			_ = c.Close()
		}
	}()
	mock := &mockDialer{dialTarget: echoLn.Addr().String()}
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()
	ctrl := newTestController(outW, mock)
	done := make(chan struct{})
	go func() {
		ctrl.Run(inR)
		close(done)
	}()

	outScan := bufio.NewScanner(outR)
	send := func(req ControlRequest) ControlResponse {
		t.Helper()
		raw, _ := json.Marshal(req)
		_, _ = inW.Write(append(raw, '\n'))
		if !outScan.Scan() {
			t.Fatalf("missing response for op %q", req.Op)
		}
		var resp ControlResponse
		if err := json.Unmarshal(outScan.Bytes(), &resp); err != nil {
			t.Fatalf("decode response for op %q: %v", req.Op, err)
		}
		return resp
	}

	peersResp := send(ControlRequest{ID: 1, Op: "peers"})
	if !peersResp.OK {
		t.Fatalf("peers op failed: %+v", peersResp)
	}

	startResp := send(ControlRequest{
		ID:         2,
		Op:         "start",
		DialListen: "tcp:127.0.0.1:0",
		DialToken:  "rex-dial-token",
	})
	if !startResp.OK || startResp.DialAddr == "" {
		t.Fatalf("start failed: %+v", startResp)
	}

	// Port 443 must be rejected until explicitly allowlisted.
	if err := dialTestTarget(startResp.DialAddr, "rex-dial-token", "rex.tail1234.ts.net:443"); err == nil {
		t.Fatal("expected port 443 to be rejected before set_allowed_targets")
	}

	allowResp := send(ControlRequest{
		ID:             3,
		Op:             "set_allowed_targets",
		AllowedTargets: []string{"rex.tail1234.ts.net:443"},
	})
	if !allowResp.OK {
		t.Fatalf("set_allowed_targets failed: %+v", allowResp)
	}

	if err := dialTestTarget(startResp.DialAddr, "rex-dial-token", "rex.tail1234.ts.net:443"); err != nil {
		t.Fatalf("expected allowlisted Rex :443 target to succeed: %v", err)
	}

	_ = inW.Close()
	<-done
}

func dialTestTarget(dialAddr, token, target string) error {
	conn, err := dialLocalEndpoint(dialAddr, 2*time.Second)
	if err != nil {
		return err
	}
	defer conn.Close()
	req, _ := json.Marshal(dialRequest{Token: token, Addr: target})
	if _, err := conn.Write(append(req, '\n')); err != nil {
		return err
	}
	line, err := bufio.NewReader(conn).ReadBytes('\n')
	if err != nil {
		return err
	}
	var resp dialResponse
	if err := json.Unmarshal(line, &resp); err != nil {
		return err
	}
	if !resp.OK {
		return fmt.Errorf("%s", resp.Error)
	}
	return nil
}

func TestAllowedTargetsBeforeMagicSuffixLearned(t *testing.T) {
	echoLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer echoLn.Close()
	go func() {
		for {
			c, err := echoLn.Accept()
			if err != nil {
				return
			}
			_ = c.Close()
		}
	}()

	updates := make(chan StatusSnapshot, 16)
	node := NewNode(func(s StatusSnapshot) {
		updates <- s
	}, func(string, ...any) {})
	fc := newFakeIPNClient(&ipnstate.Status{BackendState: "Starting"})
	watchCtx, watchCancel := context.WithCancel(context.Background())
	node.mu.Lock()
	node.gen = 1
	gen := node.gen
	node.mu.Unlock()
	node.bgWG.Add(1)
	go func() {
		defer node.bgWG.Done()
		node.watchLoop(watchCtx, gen, fc, Config{Hostname: "icebow-mac"})
	}()
	defer func() {
		watchCancel()
		node.bgWG.Wait()
	}()

	mock := &mockDialer{dialTarget: echoLn.Addr().String()}
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()
	ctrl := newTestController(outW, mock)
	ctrl.magicSuffixFn = node.MagicDNSSuffix
	done := make(chan struct{})
	go func() {
		ctrl.Run(inR)
		close(done)
	}()

	outScan := bufio.NewScanner(outR)
	send := func(req ControlRequest) ControlResponse {
		t.Helper()
		raw, _ := json.Marshal(req)
		if _, err := inW.Write(append(raw, '\n')); err != nil {
			t.Fatal(err)
		}
		if !outScan.Scan() {
			t.Fatalf("missing response for op %q", req.Op)
		}
		var resp ControlResponse
		if err := json.Unmarshal(outScan.Bytes(), &resp); err != nil {
			t.Fatalf("decode response for op %q: %v", req.Op, err)
		}
		return resp
	}

	token := "headscale-dial-token"
	startResp := send(ControlRequest{
		ID:         1,
		Op:         "start",
		DialListen: "tcp:127.0.0.1:0",
		DialToken:  token,
	})
	if !startResp.OK || startResp.DialAddr == "" {
		t.Fatalf("start failed: %+v", startResp)
	}

	// Set custom Headscale target BEFORE watchLoop has learned MagicDNSSuffix.
	if got := node.MagicDNSSuffix(); got != "" {
		t.Fatalf("expected empty initial MagicDNSSuffix, got %q", got)
	}
	allowResp := send(ControlRequest{
		ID:             2,
		Op:             "set_allowed_targets",
		AllowedTargets: []string{"Host.Corp.Example.:443"},
	})
	if !allowResp.OK {
		t.Fatalf("set_allowed_targets failed: %+v", allowResp)
	}

	// Before MagicDNSSuffix is learned, non-.ts.net domains are still rejected.
	if err := dialTestTarget(startResp.DialAddr, token, "host.corp.example:443"); err == nil {
		t.Fatal("expected custom domain to be rejected before MagicDNSSuffix is learned")
	}

	// Simulate watchLoop learning CurrentTailnet.MagicDNSSuffix = "corp.example".
	fc.setStatus(&ipnstate.Status{
		BackendState: "Running",
		Self: &ipnstate.PeerStatus{
			TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.64.0.10")},
			DNSName:      "icebow-mac.corp.example.",
		},
		CurrentTailnet: &ipnstate.TailnetStatus{
			Name:           "corp.example",
			MagicDNSSuffix: "corp.example.",
		},
	})
	fc.events <- ipn.Notify{State: statePtr(ipn.Running)}
	waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "running" })

	if got := node.MagicDNSSuffix(); got != "corp.example" {
		t.Fatalf("expected learned MagicDNSSuffix corp.example, got %q", got)
	}

	// Without resending set_allowed_targets, host.corp.example:443 must now succeed.
	if err := dialTestTarget(startResp.DialAddr, token, "host.corp.example:443"); err != nil {
		t.Fatalf("expected pre-registered Headscale target to succeed once suffix learned: %v", err)
	}
	// Non-allowlisted port or host on the same suffix must still be rejected.
	if err := dialTestTarget(startResp.DialAddr, token, "host.corp.example:22"); err == nil {
		t.Fatal("expected non-allowlisted port 22 to be rejected")
	}
	if err := dialTestTarget(startResp.DialAddr, token, "other.corp.example:443"); err == nil {
		t.Fatal("expected non-allowlisted host on port 443 to be rejected")
	}

	_ = inW.Close()
	<-done
}

func TestPipeBidirectionalAllowsActiveStreamPastHalfCloseIdleTimeout(t *testing.T) {
	// Active response streaming longer than idleTimeout after client half-close must succeed.
	backendLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer backendLn.Close()
	go func() {
		srv, err := backendLn.Accept()
		if err != nil {
			return
		}
		defer srv.Close()
		_, _ = io.ReadAll(srv) // wait for half-close FIN
		for i := 0; i < 6; i++ {
			time.Sleep(25 * time.Millisecond)
			if _, err := srv.Write([]byte("chunk\n")); err != nil {
				return
			}
		}
	}()

	proxyLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer proxyLn.Close()
	pipeDone := make(chan struct{})
	go func() {
		defer close(pipeDone)
		a, err := proxyLn.Accept()
		if err != nil {
			return
		}
		defer a.Close()
		b, err := net.Dial("tcp", backendLn.Addr().String())
		if err != nil {
			return
		}
		defer b.Close()
		// Total stream takes ~150ms (> 70ms idleTimeout), but each chunk arrives every 25ms (< 70ms).
		pipeBidirectionalWithIdleTimeout(a, b, 70*time.Millisecond)
	}()

	client, err := net.Dial("tcp", proxyLn.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer client.Close()
	if _, err := client.Write([]byte("req")); err != nil {
		t.Fatal(err)
	}
	if tc, ok := client.(*net.TCPConn); ok {
		_ = tc.CloseWrite()
	}
	got, err := io.ReadAll(client)
	if err != nil {
		t.Fatalf("read streamed response: %v", err)
	}
	want := strings.Repeat("chunk\n", 6)
	if string(got) != want {
		t.Fatalf("expected full streamed response %q, got %q", want, string(got))
	}
	<-pipeDone
}
