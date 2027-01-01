package tsbridge

import (
	"context"
	"errors"
	"fmt"
	"log"
	"net"
	"os"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/tsnet"
)

// DefaultIcebowPort is the virtual TCP port inside the isolated tsnet node used for
// Icebow's mutual-TLS + yamux link.
const DefaultIcebowPort uint16 = 44330

// Config controls how a Node joins a tailnet.
type Config struct {
	StateDir   string `json:"state_dir"`
	Hostname   string `json:"hostname"`
	ControlURL string `json:"control_url,omitempty"`
	AuthKey    string `json:"auth_key,omitempty"`
}

// Dialer is the minimal interface used by the IPC layer so unit tests can substitute an
// in-memory loopback dialer/listener without needing a live tailnet.
type Dialer interface {
	Dial(ctx context.Context, addr string) (net.Conn, error)
	Listen(port uint16) (net.Listener, error)
}

// Node wraps tailscale.com/tsnet.Server so both the Phase 1 desktop sidecar (cmd/icebow-tsnet)
// and Phase 2 mobile C-ABI wrapper (capi) share identical lifecycle and status logic.
type Node struct {
	lifecycleMu      sync.Mutex
	netChangeMu      sync.Mutex
	lastNetChangeGen uint64
	lastNetChangeIf  string
	lastNetChangeAt  time.Time
	changeMu         sync.Mutex // Held, before mu, over a change of status and its callback.
	mu               sync.Mutex
	gen              uint64
	srv              *tsnet.Server
	lc               *local.Client
	cfg              Config
	ctx              context.Context
	cancel           context.CancelFunc
	routeUnreg       func()
	lastPollAt       time.Time
	bgWG             sync.WaitGroup
	status           StatusSnapshot
	signIn           *login // From when a page is asked for until the node needs no sign-in.
	magicSuffix      string
	onStatus         func(StatusSnapshot)
	logf             func(format string, args ...any)
}

// NewNode constructs an idle Node. Call Start to bring it onto the tailnet.
func NewNode(onStatus func(StatusSnapshot), logf func(format string, args ...any)) *Node {
	if logf == nil {
		logf = log.Printf
	}
	return &Node{
		status:   StatusSnapshot{State: "off"},
		onStatus: onStatus,
		logf:     logf,
	}
}

// MagicDNSSuffix returns the active tailnet's MagicDNS suffix (e.g. "tail1234.ts.net" or a
// Headscale custom base domain), lowercased without leading/trailing dots.
func (n *Node) MagicDNSSuffix() string {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.magicSuffix
}

// Start initializes and starts the embedded tsnet node without blocking for interactive login.
func (n *Node) Start(cfg Config) error {
	if strings.TrimSpace(cfg.StateDir) == "" {
		return errors.New("state_dir is required")
	}
	if err := os.MkdirAll(cfg.StateDir, 0o700); err != nil {
		return fmt.Errorf("create state_dir: %w", err)
	}
	_ = os.Chmod(cfg.StateDir, 0o700)
	// tsnet picks its log directory independently of Dir, and panics on Android, where an app
	// process has no home or cache directory for it to find.
	if runtime.GOOS == "android" {
		_ = os.Setenv("TS_LOGS_DIR", cfg.StateDir)
	}

	hostname := sanitizeHostname(cfg.Hostname)
	if hostname == "" {
		hostname = "icebow"
	}
	cfg.Hostname = hostname
	cfg.ControlURL = strings.TrimSpace(cfg.ControlURL)
	cfg.AuthKey = strings.TrimSpace(cfg.AuthKey)

	n.lifecycleMu.Lock()
	defer n.lifecycleMu.Unlock()

	// Stop any previous server cleanly and wait for its background goroutines to exit.
	_ = n.stopLocked(false)

	// Prime the OS default-route monitor before srv.Start() so netmon can see the active
	// iOS route interface as early as possible during cold startup.
	primeDefaultRouteMonitor()

	srv := &tsnet.Server{
		Dir:        cfg.StateDir,
		Hostname:   cfg.Hostname,
		ControlURL: cfg.ControlURL,
		AuthKey:    cfg.AuthKey,
		Logf:       func(string, ...any) {},
		UserLogf:   n.logf,
	}

	if err := srv.Start(); err != nil {
		_ = srv.Close()
		n.setStatus(StatusSnapshot{
			State:      "error",
			Hostname:   cfg.Hostname,
			ControlURL: cfg.ControlURL,
			Error:      err.Error(),
		})
		return err
	}

	lc, err := srv.LocalClient()
	if err != nil {
		_ = srv.Close()
		n.setStatus(StatusSnapshot{
			State:      "error",
			Hostname:   cfg.Hostname,
			ControlURL: cfg.ControlURL,
			Error:      err.Error(),
		})
		return err
	}

	ctx, cancel := context.WithCancel(context.Background())

	n.mu.Lock()
	n.gen++
	gen := n.gen
	n.srv = srv
	n.lc = lc
	n.cfg = cfg
	n.ctx = ctx
	n.cancel = cancel
	n.lastPollAt = time.Time{}
	n.magicSuffix = ""
	n.mu.Unlock()

	routeUnreg := startDefaultRouteMonitor(
		func() { n.networkChange(context.Background(), false) },
		func() { n.PollNetwork() },
	)
	n.mu.Lock()
	if n.gen == gen {
		n.routeUnreg = routeUnreg
		routeUnreg = nil
	}
	n.mu.Unlock()
	if routeUnreg != nil {
		routeUnreg()
	}

	n.setStatusForGen(gen, StatusSnapshot{
		State:      "starting",
		Hostname:   cfg.Hostname,
		ControlURL: cfg.ControlURL,
	})

	n.bgWG.Add(1)
	go func() {
		defer n.bgWG.Done()
		n.watchLoop(ctx, gen, localIPNClient{lc: lc}, cfg)
	}()
	return nil
}

// Stop shuts down the embedded tsnet node and waits for background watchers to exit.
func (n *Node) Stop() error {
	n.lifecycleMu.Lock()
	defer n.lifecycleMu.Unlock()
	return n.stopLocked(true)
}

func (n *Node) stopLocked(emitStopped bool) error {
	n.mu.Lock()
	n.gen++
	srv := n.srv
	cancel := n.cancel
	routeUnreg := n.routeUnreg
	cfg := n.cfg
	n.srv = nil
	n.lc = nil
	n.ctx = nil
	n.cancel = nil
	n.routeUnreg = nil
	n.magicSuffix = ""
	n.mu.Unlock()

	if routeUnreg != nil {
		routeUnreg()
	}
	if cancel != nil {
		cancel()
	}
	var err error
	if srv != nil {
		err = srv.Close()
	}
	n.bgWG.Wait()
	if emitStopped {
		n.setStatus(StatusSnapshot{
			State:      "stopped",
			Hostname:   cfg.Hostname,
			ControlURL: cfg.ControlURL,
		})
	}
	return err
}

// Logout logs out the current node from the tailnet control plane and clears persisted state.
func (n *Node) Logout(ctx context.Context) error {
	n.lifecycleMu.Lock()
	defer n.lifecycleMu.Unlock()

	n.mu.Lock()
	lc := n.lc
	stateDir := n.cfg.StateDir
	n.mu.Unlock()

	if lc != nil {
		logoutCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
		_ = lc.Logout(logoutCtx)
		cancel()
	}
	_ = n.stopLocked(false)
	if stateDir != "" {
		if err := os.RemoveAll(stateDir); err != nil {
			return fmt.Errorf("clear state_dir: %w", err)
		}
	}
	n.mu.Lock()
	n.cfg = Config{}
	n.mu.Unlock()
	n.setStatus(StatusSnapshot{State: "off"})
	return nil
}

// Listen opens a TCP listener on the embedded tailnet node on the specified port.
func (n *Node) Listen(port uint16) (net.Listener, error) {
	n.mu.Lock()
	srv := n.srv
	n.mu.Unlock()
	if srv == nil {
		return nil, errors.New("tsnet node is not started")
	}
	return srv.Listen("tcp", fmt.Sprintf(":%d", port))
}

// Dial opens a TCP connection to a verified peer on the embedded tailnet node.
// Targets are resolved strictly against the embedded node's own netmap peers/self so
// tsnet.Server.Dial can never fall back to host DNS or the host OS network.
func (n *Node) Dial(ctx context.Context, addr string) (net.Conn, error) {
	n.mu.Lock()
	srv := n.srv
	lc := n.lc
	n.mu.Unlock()
	if srv == nil || lc == nil {
		return nil, errors.New("tsnet node is not started")
	}

	_, host, port, err := CanonicalizeTailnetTarget(addr, n.MagicDNSSuffix())
	if err != nil {
		return nil, err
	}

	peerIP, err := resolveTailnetPeerIP(ctx, lc, host)
	if err != nil {
		return nil, err
	}

	target := net.JoinHostPort(peerIP.String(), strconv.Itoa(int(port)))
	return srv.Dial(ctx, "tcp", target)
}

func sanitizeHostname(raw string) string {
	raw = strings.ToLower(strings.TrimSpace(raw))
	var b strings.Builder
	lastDash := false
	for _, r := range raw {
		if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') {
			b.WriteRune(r)
			lastDash = false
		} else if !lastDash && b.Len() > 0 {
			b.WriteByte('-')
			lastDash = true
		}
		if b.Len() >= 63 {
			break
		}
	}
	return strings.Trim(b.String(), "-")
}
