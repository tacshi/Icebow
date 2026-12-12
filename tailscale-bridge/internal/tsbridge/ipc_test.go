package tsbridge

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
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

func TestValidateDialTargetEnforcesTailnetSSRFGuard(t *testing.T) {
	allowed := map[string]struct{}{
		"100.88.1.2:55123": {},
	}
	valid := []string{
		"100.64.0.1:44330",
		"100.127.255.254:44330",
		"[fd7a:115c:a1e0::1]:44330",
		"alton-rockymac.tail1234.ts.net:44330",
		"100.88.1.2:55123",
	}
	for _, target := range valid {
		if err := ValidateDialTarget(target, DefaultAltonPort, allowed); err != nil {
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
		"alton-rockymac.tail1234.ts.net:22",
		"100.63.255.255:44330",
		"100.128.0.1:44330",
		"[fd7a:115c:a1e0::1%en0]:44330",
		"[::ffff:192.168.1.10]:44330",
	}
	for _, target := range rejected {
		if err := ValidateDialTarget(target, DefaultAltonPort, allowed); err == nil {
			t.Fatalf("expected %q to be rejected", target)
		}
	}

	// IPv4-mapped IPv6 tailnet address must canonicalize to unmapped IPv4.
	canon, host, port, err := CanonicalizeTailnetTarget("[::ffff:100.64.0.1]:44330", "")
	if err != nil || canon != "100.64.0.1:44330" || host != "100.64.0.1" || port != 44330 {
		t.Fatalf("unexpected canonicalization: canon=%q host=%q port=%d err=%v", canon, host, port, err)
	}

	// Headscale custom MagicDNS suffix must be accepted when supplied.
	canon, _, _, err = CanonicalizeTailnetTarget("Alton-Mac.headscale.example.internal.:44330", "headscale.example.internal")
	if err != nil || canon != "alton-mac.headscale.example.internal:44330" {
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

	dir, err := os.MkdirTemp("/tmp", "alton-ts-*")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	sockPath := filepath.Join(dir, "dial.sock")
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()

	ctrl := NewTestController(outW, &mockDialer{dialTarget: echoLn.Addr().String()})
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
		AltonPort:  DefaultAltonPort,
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

	// Valid token + tailnet Alton port must pipe bidirectionally.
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
	ctrl := NewTestController(outW, mock)
	done := make(chan struct{})
	go func() {
		ctrl.Run(inR)
		close(done)
	}()

	outScan := bufio.NewScanner(outR)
	raw, _ := json.Marshal(ControlRequest{
		ID:           1,
		Op:           "listen",
		Port:         DefaultAltonPort,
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
	ctrl := NewTestController(outW, mock)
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
