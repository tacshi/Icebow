package tsbridge

import (
	"bufio"
	"context"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

const (
	maxControlLineBytes = 256 * 1024
	maxDialHeaderBytes  = 4 * 1024
	maxConcurrentConns  = 128
	dialHeaderTimeout   = 5 * time.Second
	dialConnectTimeout  = 15 * time.Second
	forwardDialTimeout  = 5 * time.Second
	halfCloseDrainLimit = 5 * time.Second
)

// ControlRequest is one NDJSON line sent from the owner process over the private stdin pipe.
type ControlRequest struct {
	ID             uint64   `json:"id"`
	Op             string   `json:"op"`
	StateDir       string   `json:"state_dir,omitempty"`
	Hostname       string   `json:"hostname,omitempty"`
	ControlURL     string   `json:"control_url,omitempty"`
	AuthKey        string   `json:"auth_key,omitempty"`
	DialListen     string   `json:"dial_listen,omitempty"`
	DialToken      string   `json:"dial_token,omitempty"`
	IcebowPort      uint16   `json:"icebow_port,omitempty"`
	Port           uint16   `json:"port,omitempty"`
	ForwardAddr    string   `json:"forward_addr,omitempty"`
	ForwardToken   string   `json:"forward_token,omitempty"`
	AllowedTargets []string `json:"allowed_targets,omitempty"`
	DeniedPIDs     []int    `json:"denied_pids,omitempty"`
}

// ControlResponse is one NDJSON response line written to stdout.
type ControlResponse struct {
	ID       uint64          `json:"id,omitempty"`
	Event    string          `json:"event,omitempty"`
	OK       bool            `json:"ok,omitempty"`
	Error    string          `json:"error,omitempty"`
	DialAddr string          `json:"dial_addr,omitempty"`
	Status   *StatusSnapshot `json:"status,omitempty"`
	Peers    []PeerInfo      `json:"peers,omitempty"`
}

type dialRequest struct {
	Token string `json:"token"`
	Addr  string `json:"addr"`
}

type dialResponse struct {
	OK    bool   `json:"ok"`
	Error string `json:"error,omitempty"`
}

type forwardHeader struct {
	Token      string `json:"token"`
	RemoteAddr string `json:"remote_addr"`
}

func isTailnetIP(ip netip.Addr) bool {
	if !ip.IsValid() || ip.Zone() != "" {
		return false
	}
	ip = ip.Unmap()
	if ip.Is4() {
		b := ip.As4()
		return b[0] == 100 && b[1] >= 64 && b[1] <= 127
	}
	if ip.Is6() {
		b := ip.As16()
		return b[0] == 0xfd && b[1] == 0x7a && b[2] == 0x11 && b[3] == 0x5c && b[4] == 0xa1 && b[5] == 0xe0
	}
	return false
}

// CanonicalizeTailnetTarget validates and normalizes a tailnet host:port into its canonical form
// (unmapped IPv4/IPv6 with no zone, or lowercased DNS name matching ".ts.net" or extraSuffix).
func CanonicalizeTailnetTarget(addr string, extraSuffix string) (canonical string, host string, port uint16, err error) {
	addr = strings.TrimSpace(addr)
	if addr == "" {
		return "", "", 0, errors.New("empty dial target")
	}
	rawHost, portStr, err := net.SplitHostPort(addr)
	if err != nil {
		return "", "", 0, fmt.Errorf("invalid target host:port: %w", err)
	}
	portVal, err := strconv.ParseUint(portStr, 10, 16)
	if err != nil || portVal == 0 {
		return "", "", 0, errors.New("invalid target port")
	}
	port = uint16(portVal)
	trimmed := strings.TrimSuffix(strings.TrimSpace(rawHost), ".")
	if ip, parseErr := netip.ParseAddr(trimmed); parseErr == nil {
		if ip.Zone() != "" {
			return "", "", 0, fmt.Errorf("zoned target IP %q is not permitted", trimmed)
		}
		ip = ip.Unmap()
		if !isTailnetIP(ip) {
			return "", "", 0, fmt.Errorf("target host %q is not a tailnet address", trimmed)
		}
		host = ip.String()
		return net.JoinHostPort(host, strconv.Itoa(int(port))), host, port, nil
	}

	lower := strings.ToLower(trimmed)
	if !isTailnetDNSName(lower, extraSuffix) {
		return "", "", 0, fmt.Errorf("target host %q is not a tailnet address", trimmed)
	}
	return net.JoinHostPort(lower, strconv.Itoa(int(port))), lower, port, nil
}

// ValidateTailnetHostPort enforces that an in-process dial target is strictly a tailnet IP
// (100.64.0.0/10 or fd7a:115c:a1e0::/48) or valid MagicDNS host with a non-zero port.
func ValidateTailnetHostPort(addr string) error {
	_, _, _, err := CanonicalizeTailnetTarget(addr, "")
	return err
}

// ValidateDialTarget enforces the tailnet SSRF guard: the shared dial socket may only connect to
// tailnet IPv4 (100.64.0.0/10), tailnet IPv6 (fd7a:115c:a1e0::/48), or valid MagicDNS targets on
// Icebow's virtual port (default 44330), or an explicitly allowlisted canonical host:port.
func ValidateDialTarget(addr string, icebowPort uint16, allowed map[string]struct{}) error {
	_, err := validateDialTargetWithSuffix(addr, icebowPort, allowed, "")
	return err
}

func validateDialTargetWithSuffix(addr string, icebowPort uint16, allowed map[string]struct{}, extraSuffix string) (string, error) {
	canonical, _, port, err := CanonicalizeTailnetTarget(addr, extraSuffix)
	if err != nil {
		return "", err
	}
	if icebowPort == 0 {
		icebowPort = DefaultIcebowPort
	}
	if port == icebowPort {
		return canonical, nil
	}
	if _, ok := allowed[canonical]; ok {
		return canonical, nil
	}
	return "", fmt.Errorf("target port %d is not permitted on tailnet dial socket", port)
}

func isTailnetDNSName(lower string, extraSuffix string) bool {
	if len(lower) == 0 || len(lower) > 253 {
		return false
	}
	if strings.HasPrefix(lower, ".") || strings.HasPrefix(lower, "-") || strings.HasSuffix(lower, "-") || strings.Contains(lower, "..") {
		return false
	}
	for i := 0; i < len(lower); i++ {
		c := lower[i]
		if !((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-' || c == '.') {
			return false
		}
	}
	if strings.HasSuffix(lower, ".ts.net") {
		return true
	}
	extra := strings.ToLower(strings.Trim(strings.TrimSpace(extraSuffix), "."))
	return extra != "" && strings.HasSuffix(lower, "."+extra)
}

// Controller manages the private stdin/stdout control loop, restricted dial listener, and
// authenticated inbound forwarder for a Dialer/Node.
type Controller struct {
	node          *Node
	dialer        Dialer
	magicSuffixFn func() string
	outMu         sync.Mutex
	out           io.Writer
	mu            sync.Mutex
	dialLn        net.Listener
	dialUnix      string
	dialStop      chan struct{}
	dialToken     []byte
	icebowPort     uint16
	rawAllowed    []string
	allowed       map[string]struct{}
	deniedPID     map[int]struct{}
	tsLn          net.Listener
	tsStop        chan struct{}
	dialSem       chan struct{}
	inboundSem    chan struct{}
	shutdownOnce  sync.Once
	logf          func(string, ...any)
}

// NewController creates a Controller backed by a real tsnet Node.
func NewController(out io.Writer, logf func(string, ...any)) *Controller {
	if logf == nil {
		logf = log.Printf
	}
	c := &Controller{
		out:        out,
		icebowPort:  DefaultIcebowPort,
		allowed:    make(map[string]struct{}),
		deniedPID:  make(map[int]struct{}),
		dialSem:    make(chan struct{}, maxConcurrentConns),
		inboundSem: make(chan struct{}, maxConcurrentConns),
		logf:       logf,
	}
	c.node = NewNode(func(snap StatusSnapshot) {
		c.writeJSON(ControlResponse{Event: "status", Status: &snap})
	}, logf)
	c.dialer = c.node
	return c
}

// NewTestController creates a Controller backed by a custom Dialer (for unit tests).
func NewTestController(out io.Writer, dialer Dialer) *Controller {
	return &Controller{
		dialer:     dialer,
		out:        out,
		icebowPort:  DefaultIcebowPort,
		allowed:    make(map[string]struct{}),
		deniedPID:  make(map[int]struct{}),
		dialSem:    make(chan struct{}, maxConcurrentConns),
		inboundSem: make(chan struct{}, maxConcurrentConns),
		logf:       func(string, ...any) {},
	}
}

func acquireConnSlot(sem chan struct{}, stop <-chan struct{}) bool {
	if sem == nil {
		return true
	}
	select {
	case sem <- struct{}{}:
		return true
	case <-stop:
		return false
	}
}

func releaseConnSlot(sem chan struct{}) {
	if sem != nil {
		<-sem
	}
}

// Run reads NDJSON control commands from in until EOF or error, then tears down all listeners and
// shuts down the embedded node.
func (c *Controller) Run(in io.Reader) {
	defer c.Shutdown()
	scanner := bufio.NewScanner(in)
	scanner.Buffer(make([]byte, 4096), maxControlLineBytes)
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" {
			continue
		}
		var req ControlRequest
		if err := json.Unmarshal([]byte(line), &req); err != nil {
			c.writeJSON(ControlResponse{OK: false, Error: fmt.Sprintf("invalid json: %v", err)})
			continue
		}
		resp := c.handle(req)
		c.writeJSON(resp)
	}
	if err := scanner.Err(); err != nil {
		c.logf("control loop exited with scanner error: %v", err)
	}
}

// Shutdown closes active listeners, removes the Unix dial socket, and stops the node.
// Serialized with sync.Once so concurrent signal handlers wait for shutdown to finish.
func (c *Controller) Shutdown() {
	c.shutdownOnce.Do(func() {
		c.stopInboundListener()
		c.stopDialListener()
		if c.node != nil {
			_ = c.node.Stop()
		}
	})
}

func (c *Controller) handle(req ControlRequest) ControlResponse {
	switch req.Op {
	case "start":
		return c.handleStart(req)
	case "listen":
		return c.handleListen(req)
	case "unlisten":
		c.stopInboundListener()
		return ControlResponse{ID: req.ID, OK: true}
	case "set_allowed_targets":
		c.setAllowedTargets(req.AllowedTargets)
		return ControlResponse{ID: req.ID, OK: true}
	case "set_denied_pids":
		c.setDeniedPIDs(req.DeniedPIDs)
		return ControlResponse{ID: req.ID, OK: true}
	case "status":
		if c.node == nil {
			return ControlResponse{ID: req.ID, OK: true, Status: &StatusSnapshot{State: "running"}}
		}
		st := c.node.Status()
		return ControlResponse{ID: req.ID, OK: true, Status: &st}
	case "peers":
		if c.node == nil {
			return ControlResponse{ID: req.ID, OK: true, Peers: []PeerInfo{}}
		}
		peers, err := c.node.Peers(context.Background())
		if err != nil {
			return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
		}
		return ControlResponse{ID: req.ID, OK: true, Peers: peers}
	case "logout":
		c.stopInboundListener()
		if c.node != nil {
			if err := c.node.Logout(context.Background()); err != nil {
				return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
			}
		}
		return ControlResponse{ID: req.ID, OK: true}
	case "stop":
		c.stopInboundListener()
		if c.node != nil {
			_ = c.node.Stop()
		}
		return ControlResponse{ID: req.ID, OK: true}
	case "network_change":
		if c.node != nil {
			c.node.NetworkChange(context.Background())
		}
		return ControlResponse{ID: req.ID, OK: true}
	default:
		return ControlResponse{ID: req.ID, OK: false, Error: fmt.Sprintf("unknown op %q", req.Op)}
	}
}

func (c *Controller) handleStart(req ControlRequest) ControlResponse {
	if req.DialToken == "" {
		return ControlResponse{ID: req.ID, OK: false, Error: "dial_token is required"}
	}
	c.stopInboundListener()

	port := req.IcebowPort
	if port == 0 {
		port = DefaultIcebowPort
	}
	c.mu.Lock()
	c.dialToken = []byte(req.DialToken)
	c.icebowPort = port
	c.mu.Unlock()

	var dialAddr string
	if req.DialListen != "" {
		addr, err := c.startDialListener(req.DialListen)
		if err != nil {
			return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
		}
		dialAddr = addr
	}

	if c.node != nil {
		if err := c.node.Start(Config{
			StateDir:   req.StateDir,
			Hostname:   req.Hostname,
			ControlURL: req.ControlURL,
			AuthKey:    req.AuthKey,
		}); err != nil {
			c.stopDialListener()
			return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
		}
	}
	return ControlResponse{ID: req.ID, OK: true, DialAddr: dialAddr}
}

func (c *Controller) handleListen(req ControlRequest) ControlResponse {
	if req.ForwardAddr == "" || req.ForwardToken == "" {
		return ControlResponse{ID: req.ID, OK: false, Error: "forward_addr and forward_token are required"}
	}
	port := req.Port
	if port == 0 {
		port = DefaultIcebowPort
	}
	c.stopInboundListener()

	ln, err := c.dialer.Listen(port)
	if err != nil {
		return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
	}
	stop := make(chan struct{})
	c.mu.Lock()
	c.tsLn = ln
	c.tsStop = stop
	c.mu.Unlock()

	go c.acceptInboundLoop(ln, req.ForwardAddr, req.ForwardToken, stop)
	return ControlResponse{ID: req.ID, OK: true}
}

func (c *Controller) acceptInboundLoop(ln net.Listener, forwardAddr, forwardToken string, stop chan struct{}) {
	for {
		remoteConn, err := ln.Accept()
		if err != nil {
			select {
			case <-stop:
				return
			default:
			}
			if errors.Is(err, net.ErrClosed) {
				return
			}
			time.Sleep(50 * time.Millisecond)
			continue
		}
		if !acquireConnSlot(c.inboundSem, stop) {
			_ = remoteConn.Close()
			return
		}
		go func(conn net.Conn) {
			defer releaseConnSlot(c.inboundSem)
			forwardInboundConn(conn, forwardAddr, forwardToken)
		}(remoteConn)
	}
}

func forwardInboundConn(remoteConn net.Conn, forwardAddr, forwardToken string) {
	defer remoteConn.Close()
	remoteAddr := ""
	if ra := remoteConn.RemoteAddr(); ra != nil {
		remoteAddr = ra.String()
	}
	localConn, err := dialLocalEndpoint(forwardAddr, forwardDialTimeout)
	if err != nil {
		return
	}
	defer localConn.Close()

	hdr := forwardHeader{
		Token:      forwardToken,
		RemoteAddr: remoteAddr,
	}
	raw, err := json.Marshal(hdr)
	if err != nil {
		return
	}
	raw = append(raw, '\n')
	_ = localConn.SetWriteDeadline(time.Now().Add(dialHeaderTimeout))
	if _, err := localConn.Write(raw); err != nil {
		return
	}
	_ = localConn.SetWriteDeadline(time.Time{})

	pipeBidirectional(remoteConn, localConn)
}

func dialLocalEndpoint(spec string, timeout time.Duration) (net.Conn, error) {
	if path, ok := strings.CutPrefix(spec, "unix:"); ok {
		return net.DialTimeout("unix", path, timeout)
	}
	if addr, ok := strings.CutPrefix(spec, "tcp:"); ok {
		return net.DialTimeout("tcp", addr, timeout)
	}
	return net.DialTimeout("tcp", spec, timeout)
}

func isLoopbackBindAddr(addr string) bool {
	host, _, err := net.SplitHostPort(addr)
	if err != nil {
		return false
	}
	if strings.EqualFold(host, "localhost") {
		return true
	}
	ip, err := netip.ParseAddr(host)
	return err == nil && ip.IsLoopback()
}

func (c *Controller) startDialListener(spec string) (string, error) {
	c.stopDialListener()

	var ln net.Listener
	var unixPath string
	var err error
	if path, ok := strings.CutPrefix(spec, "unix:"); ok {
		parent := filepath.Dir(path)
		if err := os.MkdirAll(parent, 0o700); err != nil {
			return "", fmt.Errorf("create dial unix dir %s: %w", parent, err)
		}
		if err := os.Chmod(parent, 0o700); err != nil {
			return "", fmt.Errorf("chmod dial unix dir %s: %w", parent, err)
		}
		if info, err := os.Lstat(parent); err != nil {
			return "", fmt.Errorf("stat dial unix dir %s: %w", parent, err)
		} else if !info.IsDir() {
			return "", fmt.Errorf("dial unix dir %s is not a directory", parent)
		}
		if err := os.Remove(path); err != nil && !errors.Is(err, os.ErrNotExist) {
			return "", fmt.Errorf("remove stale dial unix %s: %w", path, err)
		}
		ln, err = net.Listen("unix", path)
		if err != nil {
			return "", fmt.Errorf("listen dial unix %s: %w", path, err)
		}
		if err := os.Chmod(path, 0o600); err != nil {
			_ = ln.Close()
			_ = os.Remove(path)
			return "", fmt.Errorf("chmod dial unix %s: %w", path, err)
		}
		unixPath = path
	} else {
		addr := strings.TrimPrefix(spec, "tcp:")
		if addr == "" {
			addr = "127.0.0.1:0"
		}
		if !isLoopbackBindAddr(addr) {
			return "", fmt.Errorf("dial tcp listener must bind to loopback, got %q", addr)
		}
		ln, err = net.Listen("tcp", addr)
		if err != nil {
			return "", fmt.Errorf("listen dial tcp %s: %w", addr, err)
		}
	}

	stop := make(chan struct{})
	c.mu.Lock()
	c.dialLn = ln
	c.dialUnix = unixPath
	c.dialStop = stop
	c.mu.Unlock()

	go c.acceptDialLoop(ln, stop)
	if unixPath != "" {
		return "unix:" + unixPath, nil
	}
	return "tcp:" + ln.Addr().String(), nil
}

func (c *Controller) acceptDialLoop(ln net.Listener, stop chan struct{}) {
	for {
		conn, err := ln.Accept()
		if err != nil {
			select {
			case <-stop:
				return
			default:
			}
			if errors.Is(err, net.ErrClosed) {
				return
			}
			time.Sleep(50 * time.Millisecond)
			continue
		}
		if !acquireConnSlot(c.dialSem, stop) {
			_ = conn.Close()
			return
		}
		go func(cConn net.Conn) {
			defer releaseConnSlot(c.dialSem)
			c.handleDialConn(cConn)
		}(conn)
	}
}

func (c *Controller) handleDialConn(conn net.Conn) {
	defer conn.Close()

	if _, isUnix := conn.(*net.UnixConn); isUnix && (runtime.GOOS == "darwin" || runtime.GOOS == "linux") {
		uid, pid, ok := unixPeerCred(conn)
		if !ok {
			return
		}
		if want := currentUID(); want >= 0 && uid != want {
			return
		}
		if c.hasDeniedPIDs() && (pid <= 0 || c.isDeniedPID(pid)) {
			return
		}
	}

	_ = conn.SetDeadline(time.Now().Add(dialHeaderTimeout))
	br := bufio.NewReaderSize(io.LimitReader(conn, maxDialHeaderBytes), maxDialHeaderBytes)
	line, err := br.ReadBytes('\n')
	if err != nil {
		return
	}
	var req dialRequest
	if err := json.Unmarshal(line, &req); err != nil {
		writeDialResponse(conn, dialResponse{OK: false, Error: "invalid dial request"})
		return
	}
	if !c.validDialToken(req.Token) {
		writeDialResponse(conn, dialResponse{OK: false, Error: "unauthorized"})
		return
	}
	canonicalAddr, err := c.validateTarget(req.Addr)
	if err != nil {
		writeDialResponse(conn, dialResponse{OK: false, Error: err.Error()})
		return
	}

	_ = conn.SetDeadline(time.Time{})
	ctx, cancel := context.WithTimeout(context.Background(), dialConnectTimeout)
	remote, err := c.dialer.Dial(ctx, canonicalAddr)
	cancel()
	if err != nil {
		writeDialResponse(conn, dialResponse{OK: false, Error: err.Error()})
		return
	}
	defer remote.Close()

	if !writeDialResponse(conn, dialResponse{OK: true}) {
		return
	}

	// Drain any bytes buffered by bufio.Reader before raw copy.
	if br.Buffered() > 0 {
		if _, err := io.CopyN(remote, br, int64(br.Buffered())); err != nil {
			return
		}
	}
	pipeBidirectional(conn, remote)
}

func writeDialResponse(conn net.Conn, resp dialResponse) bool {
	raw, err := json.Marshal(resp)
	if err != nil {
		return false
	}
	raw = append(raw, '\n')
	_ = conn.SetWriteDeadline(time.Now().Add(dialHeaderTimeout))
	_, err = conn.Write(raw)
	_ = conn.SetWriteDeadline(time.Time{})
	return err == nil
}

type halfCloseIdleReader struct {
	conn        net.Conn
	idleTimeout time.Duration
	draining    atomic.Bool
}

func (r *halfCloseIdleReader) startDrain() {
	r.draining.Store(true)
	_ = r.conn.SetReadDeadline(time.Now().Add(r.idleTimeout))
}

func (r *halfCloseIdleReader) Read(p []byte) (int, error) {
	if r.draining.Load() {
		_ = r.conn.SetReadDeadline(time.Now().Add(r.idleTimeout))
	}
	n, err := r.conn.Read(p)
	if n > 0 && r.draining.Load() {
		_ = r.conn.SetReadDeadline(time.Now().Add(r.idleTimeout))
	}
	return n, err
}

func pipeBidirectional(a, b net.Conn) {
	pipeBidirectionalWithIdleTimeout(a, b, halfCloseDrainLimit)
}

func pipeBidirectionalWithIdleTimeout(a, b net.Conn, idleTimeout time.Duration) {
	ra := &halfCloseIdleReader{conn: a, idleTimeout: idleTimeout}
	rb := &halfCloseIdleReader{conn: b, idleTimeout: idleTimeout}
	var wg sync.WaitGroup
	wg.Add(2)
	copyOne := func(dst net.Conn, src *halfCloseIdleReader, peerReader *halfCloseIdleReader) {
		defer wg.Done()
		_, err := io.Copy(dst, src)
		if err != nil {
			_ = dst.Close()
			_ = src.conn.Close()
			return
		}
		if cw, ok := dst.(interface{ CloseWrite() error }); ok {
			if cwErr := cw.CloseWrite(); cwErr != nil {
				_ = dst.Close()
				_ = src.conn.Close()
				return
			}
			// Bound how long the opposite direction can stay idle after half-close on a blackholed
			// peer, while refreshing the deadline on each chunk of an active response.
			peerReader.startDrain()
		} else {
			_ = dst.Close()
			_ = src.conn.Close()
		}
	}
	go copyOne(b, ra, rb)
	go copyOne(a, rb, ra)
	wg.Wait()
}

func (c *Controller) validDialToken(given string) bool {
	c.mu.Lock()
	expected := c.dialToken
	c.mu.Unlock()
	if len(expected) == 0 || len(given) != len(expected) {
		return false
	}
	return subtle.ConstantTimeCompare([]byte(given), expected) == 1
}

func (c *Controller) magicSuffix() string {
	if c.magicSuffixFn != nil {
		return c.magicSuffixFn()
	}
	if c.node == nil {
		return ""
	}
	return c.node.MagicDNSSuffix()
}

func (c *Controller) validateTarget(addr string) (string, error) {
	suffix := c.magicSuffix()
	c.mu.Lock()
	icebowPort := c.icebowPort
	rawAllowed := make([]string, len(c.rawAllowed))
	copy(rawAllowed, c.rawAllowed)
	allowed := make(map[string]struct{}, len(c.allowed)+len(c.rawAllowed))
	for k := range c.allowed {
		allowed[k] = struct{}{}
	}
	c.mu.Unlock()
	for _, raw := range rawAllowed {
		if canonical, _, _, err := CanonicalizeTailnetTarget(raw, suffix); err == nil {
			allowed[canonical] = struct{}{}
		}
	}
	return validateDialTargetWithSuffix(addr, icebowPort, allowed, suffix)
}

func (c *Controller) setAllowedTargets(targets []string) {
	suffix := c.magicSuffix()
	rawCopy := make([]string, len(targets))
	copy(rawCopy, targets)
	next := make(map[string]struct{}, len(targets))
	for _, raw := range targets {
		canonical, _, _, err := CanonicalizeTailnetTarget(raw, suffix)
		if err == nil {
			next[canonical] = struct{}{}
		}
	}
	c.mu.Lock()
	c.rawAllowed = rawCopy
	c.allowed = next
	c.mu.Unlock()
}

func (c *Controller) setDeniedPIDs(pids []int) {
	next := make(map[int]struct{}, len(pids))
	for _, pid := range pids {
		if pid > 0 {
			next[pid] = struct{}{}
		}
	}
	c.mu.Lock()
	c.deniedPID = next
	c.mu.Unlock()
}

func (c *Controller) hasDeniedPIDs() bool {
	c.mu.Lock()
	n := len(c.deniedPID)
	c.mu.Unlock()
	return n > 0
}

func (c *Controller) isDeniedPID(pid int) bool {
	c.mu.Lock()
	_, denied := c.deniedPID[pid]
	c.mu.Unlock()
	return denied
}

func (c *Controller) stopInboundListener() {
	c.mu.Lock()
	ln := c.tsLn
	stop := c.tsStop
	c.tsLn = nil
	c.tsStop = nil
	c.mu.Unlock()
	if stop != nil {
		close(stop)
	}
	if ln != nil {
		_ = ln.Close()
	}
}

func (c *Controller) stopDialListener() {
	c.mu.Lock()
	ln := c.dialLn
	unixPath := c.dialUnix
	stop := c.dialStop
	c.dialLn = nil
	c.dialUnix = ""
	c.dialStop = nil
	c.mu.Unlock()
	if stop != nil {
		close(stop)
	}
	if ln != nil {
		_ = ln.Close()
	}
	if unixPath != "" {
		_ = os.Remove(unixPath)
	}
}

func (c *Controller) writeJSON(resp ControlResponse) {
	raw, err := json.Marshal(resp)
	if err != nil {
		return
	}
	raw = append(raw, '\n')
	c.outMu.Lock()
	_, _ = c.out.Write(raw)
	c.outMu.Unlock()
}
