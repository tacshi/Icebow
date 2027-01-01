package tsbridge

import (
	"bufio"
	"context"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

const (
	maxDialHeaderBytes = 4 * 1024
	dialHeaderTimeout  = 5 * time.Second
	dialConnectTimeout = 15 * time.Second
)

type dialRequest struct {
	Token string `json:"token"`
	Addr  string `json:"addr"`
}

type dialResponse struct {
	OK    bool   `json:"ok"`
	Error string `json:"error,omitempty"`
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

	go acceptLoop(ln, c.dialSem, stop, c.handleDialConn)
	if unixPath != "" {
		return "unix:" + unixPath, nil
	}
	return "tcp:" + ln.Addr().String(), nil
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
	return validateDialTarget(addr, icebowPort, allowed, suffix)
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
