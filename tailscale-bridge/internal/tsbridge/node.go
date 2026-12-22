package tsbridge

import (
	"context"
	"errors"
	"fmt"
	"log"
	"net"
	"net/netip"
	"os"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/net/netmon"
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

// StatusSnapshot is a JSON-serializable summary of the embedded Tailscale node's state.
type StatusSnapshot struct {
	State       string   `json:"state"`
	AuthURL     string   `json:"auth_url,omitempty"`
	IPs         []string `json:"ips,omitempty"`
	DNSName     string   `json:"dns_name,omitempty"`
	TailnetName string   `json:"tailnet_name,omitempty"`
	Hostname    string   `json:"hostname,omitempty"`
	ControlURL  string   `json:"control_url,omitempty"`
	Error       string   `json:"error,omitempty"`
}

// PeerInfo summarizes another node visible on the embedded tailnet.
type PeerInfo struct {
	Hostname string   `json:"hostname"`
	DNSName  string   `json:"dns_name,omitempty"`
	IPs      []string `json:"ips,omitempty"`
	OS       string   `json:"os,omitempty"`
	Online   bool     `json:"online"`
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

// Status returns the latest observed StatusSnapshot.
func (n *Node) Status() StatusSnapshot {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.status
}

// Peers returns the other nodes currently visible in this tailnet's netmap.
func (n *Node) Peers(ctx context.Context) ([]PeerInfo, error) {
	n.mu.Lock()
	lc := n.lc
	n.mu.Unlock()
	if lc == nil {
		return nil, errors.New("tsnet node is not started")
	}
	queryCtx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	st, err := lc.Status(queryCtx)
	if err != nil || st == nil {
		if err == nil {
			err = errors.New("empty tailnet status")
		}
		return nil, fmt.Errorf("query tailnet peers: %w", err)
	}
	peers := make([]PeerInfo, 0, len(st.Peer))
	for _, peer := range st.Peer {
		if peer == nil {
			continue
		}
		dns := strings.ToLower(strings.TrimSuffix(strings.TrimSpace(peer.DNSName), "."))
		host := strings.TrimSpace(peer.HostName)
		if host == "" && dns != "" {
			host = strings.SplitN(dns, ".", 2)[0]
		}
		if host == "" && dns == "" {
			continue
		}
		var ips []string
		for _, ip := range peer.TailscaleIPs {
			u := ip.Unmap()
			if u.IsValid() && isTailnetIP(u) {
				ips = append(ips, u.String())
			}
		}
		peers = append(peers, PeerInfo{
			Hostname: host,
			DNSName:  dns,
			IPs:      ips,
			OS:       strings.TrimSpace(peer.OS),
			Online:   peer.Online,
		})
	}
	return peers, nil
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

func resolveTailnetPeerIP(ctx context.Context, lc *local.Client, host string) (netip.Addr, error) {
	statusCtx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	st, err := lc.Status(statusCtx)
	if err != nil || st == nil {
		if err == nil {
			err = errors.New("empty tailnet status")
		}
		return netip.Addr{}, fmt.Errorf("query tailnet peers: %w", err)
	}
	return resolveTailnetPeerIPFromStatus(st, host)
}

func resolveTailnetPeerIPFromStatus(st *ipnstate.Status, host string) (netip.Addr, error) {
	if st == nil {
		return netip.Addr{}, errors.New("empty tailnet status")
	}
	if st.BackendState != "Running" {
		return netip.Addr{}, fmt.Errorf("built-in Tailscale is not running (state: %s)", st.BackendState)
	}

	// If host is an IP, require that it belongs to a known peer (or self) in this tailnet so
	// tsnet never falls back to the host OS network for non-peer CGNAT/ULA addresses.
	if ip, err := netip.ParseAddr(host); err == nil {
		if ip.Zone() != "" {
			return netip.Addr{}, errors.New("zoned IP addresses are not permitted")
		}
		ip = ip.Unmap()
		if !isTailnetIP(ip) {
			return netip.Addr{}, fmt.Errorf("target IP %s is not a tailnet address", ip)
		}
		if st.Self != nil {
			for _, candidate := range st.Self.TailscaleIPs {
				if candidate.Unmap() == ip {
					return ip, nil
				}
			}
		}
		for _, peer := range st.Peer {
			if peer == nil {
				continue
			}
			for _, candidate := range peer.TailscaleIPs {
				if candidate.Unmap() == ip {
					return ip, nil
				}
			}
		}
		return netip.Addr{}, fmt.Errorf("target IP %s is not a peer in this tailnet", ip)
	}

	// Otherwise resolve the MagicDNS / Headscale DNS name strictly against Self + Peer DNSNames.
	want := strings.ToLower(strings.TrimSuffix(strings.TrimSpace(host), "."))
	pickIP := func(ips []netip.Addr) (netip.Addr, bool) {
		var fallback netip.Addr
		for _, candidate := range ips {
			u := candidate.Unmap()
			if !u.IsValid() || !isTailnetIP(u) {
				continue
			}
			if u.Is4() {
				return u, true
			}
			if !fallback.IsValid() {
				fallback = u
			}
		}
		return fallback, fallback.IsValid()
	}
	if st.Self != nil {
		selfDNS := strings.ToLower(strings.TrimSuffix(strings.TrimSpace(st.Self.DNSName), "."))
		if selfDNS != "" && selfDNS == want {
			if ip, ok := pickIP(st.Self.TailscaleIPs); ok {
				return ip, nil
			}
		}
	}
	for _, peer := range st.Peer {
		if peer == nil {
			continue
		}
		peerDNS := strings.ToLower(strings.TrimSuffix(strings.TrimSpace(peer.DNSName), "."))
		if peerDNS != "" && peerDNS == want {
			if ip, ok := pickIP(peer.TailscaleIPs); ok {
				return ip, nil
			}
		}
	}
	return netip.Addr{}, fmt.Errorf("target host %q is not a peer in this tailnet", host)
}

const (
	networkChangeTimeout    = 5 * time.Second
	netMonRefreshWaitBudget = 600 * time.Millisecond
	networkChangeDebounce   = 2 * time.Second
	pollNetworkMinInterval  = 2 * time.Second
)

// PollNetwork asks netmon to re-inspect local interfaces and default route without tearing down
// healthy sockets if nothing changed (e.g. initial iOS path discovery or 4G <-> 5G handoff).
// Coalesces rapid cellular metadata bursts to avoid hammering netmon.
func (n *Node) PollNetwork() {
	now := time.Now()
	n.mu.Lock()
	srv := n.srv
	if srv == nil || (!n.lastPollAt.IsZero() && now.Sub(n.lastPollAt) < pollNetworkMinInterval) {
		n.mu.Unlock()
		return
	}
	n.lastPollAt = now
	n.mu.Unlock()
	if sys := srv.Sys(); sys != nil {
		if nm := sys.NetMon.Get(); nm != nil {
			nm.Poll()
		}
	}
}

func shouldSkipDebouncedNetworkChange(
	lastGen uint64,
	curGen uint64,
	lastIf string,
	curIf string,
	lastAt time.Time,
	now time.Time,
	explicit bool,
) bool {
	if explicit || lastGen != curGen || lastAt.IsZero() {
		return false
	}
	if now.Sub(lastAt) >= networkChangeDebounce {
		return false
	}
	return lastIf == curIf
}

// shouldResetControlClient reports whether NetworkChange should reinitialize LocalBackend's
// controlclient via lc.Start(ctx, ipn.Options{}). On mobile route transitions or foreground
// resume where AnyInterfaceUp() never drops to false (e.g. turning Wi-Fi off while 5G is up),
// LocalBackend.linkChange does not pause/resume controlclient, leaving a hung PollNetMap socket
// (up to 120s watchdog) or 30s auth/map backoff stuck.
func shouldResetControlClient(backendState string, inMapPoll bool, explicit bool) bool {
	switch backendState {
	case "NeedsLogin", "NeedsMachineAuth", "Stopped":
		return false
	case "Starting", "NoState", "":
		return true
	case "Running":
		return !inMapPoll || explicit
	default:
		return !inMapPoll
	}
}

// NetworkChange synchronously refreshes netmon interface state, rebinds magicsock/DERP, resets
// stale/backed-off controlclient sessions, and refreshes node status (e.g. after iOS/Android
// foreground resume, Wi-Fi/cellular switches, or dial-failure recovery).
func (n *Node) NetworkChange(ctx context.Context) {
	n.networkChange(ctx, true)
}

func (n *Node) networkChange(ctx context.Context, explicit bool) {
	n.mu.Lock()
	srv := n.srv
	lc := n.lc
	cfg := n.cfg
	nodeCtx := n.ctx
	gen := n.gen
	if srv == nil || lc == nil || nodeCtx == nil {
		n.mu.Unlock()
		return
	}
	n.bgWG.Add(1)
	n.mu.Unlock()
	defer n.bgWG.Done()

	probeCtx, cancel := context.WithTimeout(nodeCtx, networkChangeTimeout)
	defer cancel()
	if ctx != nil {
		stopWatch := context.AfterFunc(ctx, cancel)
		defer stopWatch()
	}

	n.netChangeMu.Lock()
	defer n.netChangeMu.Unlock()
	if probeCtx.Err() != nil || !n.isCurrentGen(gen) {
		return
	}

	curRoute := currentRouteDebounceKey("")
	now := time.Now()
	if shouldSkipDebouncedNetworkChange(n.lastNetChangeGen, gen, n.lastNetChangeIf, curRoute, n.lastNetChangeAt, now, explicit) {
		return
	}

	sys := srv.Sys()
	var nm *netmon.Monitor
	if sys != nil {
		nm = sys.NetMon.Get()
	}
	runNetworkChangeSequence(
		probeCtx,
		func(waitCtx context.Context) {
			if nm == nil {
				return
			}
			refreshed := make(chan struct{}, 1)
			unreg := nm.RegisterChangeCallback(func(_ *netmon.ChangeDelta) {
				select {
				case refreshed <- struct{}{}:
				default:
				}
			})
			defer unreg()
			nm.InjectEvent()
			t := time.NewTimer(netMonRefreshWaitBudget)
			defer t.Stop()
			select {
			case <-refreshed:
			case <-t.C:
			case <-waitCtx.Done():
			}
		},
		func() {
			if sys != nil {
				if ms := sys.MagicSock.Get(); ms != nil {
					ms.Rebind()
				}
			}
		},
		func() {
			if sys != nil {
				if ms := sys.MagicSock.Get(); ms != nil {
					_ = ms.DebugBreakDERPConns()
				}
			}
		},
		func(resetCtx context.Context) {
			inMapPoll := false
			if sys != nil {
				if ht := sys.HealthTracker.Get(); ht != nil {
					inMapPoll = ht.GetInPollNetMap()
				}
			}
			statusCtx, statusCancel := context.WithTimeout(resetCtx, 2*time.Second)
			st, err := lc.StatusWithoutPeers(statusCtx)
			statusCancel()
			backendState := ""
			if err == nil && st != nil {
				backendState = st.BackendState
			}
			if shouldResetControlClient(backendState, inMapPoll, explicit) {
				startCtx, startCancel := context.WithTimeout(resetCtx, 3*time.Second)
				_ = lc.Start(startCtx, ipn.Options{})
				startCancel()
			}
		},
		func() {
			if sys != nil {
				if ms := sys.MagicSock.Get(); ms != nil {
					ms.ReSTUN("icebow-network-change")
				}
			}
		},
		func(statusCtx context.Context) {
			n.refreshStatus(statusCtx, gen, localIPNClient{lc: lc}, cfg, nil, "", "")
		},
	)
	finalIf := ""
	if nm != nil {
		if st := nm.InterfaceState(); st != nil && st.DefaultRouteInterface != "" {
			finalIf = st.DefaultRouteInterface
		}
	}
	n.lastNetChangeGen = gen
	n.lastNetChangeIf = currentRouteDebounceKey(finalIf)
	n.lastNetChangeAt = time.Now()
}

func currentRouteDebounceKey(ifName string) string {
	if ifName == "" {
		if dr, err := netmon.DefaultRoute(); err == nil {
			ifName = dr.InterfaceName
		}
	}
	if ifName == "" {
		return ""
	}
	ifc, err := net.InterfaceByName(ifName)
	if err != nil || ifc == nil || ifc.Flags&net.FlagUp == 0 {
		return ifName
	}
	addrs, err := ifc.Addrs()
	if err != nil {
		return ifName
	}
	if sig := routableInterfaceAddrSignature(addrs); sig != "" {
		return ifName + "|" + sig
	}
	return ifName
}

func runNetworkChangeSequence(
	ctx context.Context,
	refreshNetMon func(context.Context),
	rebind func(),
	breakDERP func(),
	resetControl func(context.Context),
	restun func(),
	refreshStatus func(context.Context),
) {
	if ctx.Err() != nil {
		return
	}
	if refreshNetMon != nil {
		refreshNetMon(ctx)
	}
	if ctx.Err() != nil {
		return
	}
	if rebind != nil {
		rebind()
	}
	if breakDERP != nil {
		breakDERP()
	}
	if ctx.Err() != nil {
		return
	}
	if resetControl != nil {
		resetControl(ctx)
	}
	if ctx.Err() != nil {
		return
	}
	if restun != nil {
		restun()
	}
	if ctx.Err() != nil {
		return
	}
	if refreshStatus != nil {
		refreshStatus(ctx)
	}
}

type ipnBusWatcher interface {
	Next() (ipn.Notify, error)
	Close() error
}

type ipnClient interface {
	WatchIPNBus(ctx context.Context, mask ipn.NotifyWatchOpt) (ipnBusWatcher, error)
	StatusWithoutPeers(ctx context.Context) (*ipnstate.Status, error)
	StartLoginInteractive(ctx context.Context) error
}

type localIPNClient struct {
	lc *local.Client
}

func (c localIPNClient) WatchIPNBus(ctx context.Context, mask ipn.NotifyWatchOpt) (ipnBusWatcher, error) {
	return c.lc.WatchIPNBus(ctx, mask)
}

func (c localIPNClient) StatusWithoutPeers(ctx context.Context) (*ipnstate.Status, error) {
	return c.lc.StatusWithoutPeers(ctx)
}

func (c localIPNClient) StartLoginInteractive(ctx context.Context) error {
	return c.lc.StartLoginInteractive(ctx)
}

func (n *Node) watchLoop(ctx context.Context, gen uint64, lc ipnClient, cfg Config) {
	backoff := 250 * time.Millisecond
	var lastAuthURL string
	var lastErr string
	loginKicked := false

	sleepBackoff := func() bool {
		t := time.NewTimer(backoff)
		defer t.Stop()
		select {
		case <-ctx.Done():
			return false
		case <-t.C:
			if backoff < 3*time.Second {
				backoff *= 2
			}
			return true
		}
	}

	for {
		if ctx.Err() != nil {
			return
		}
		watcher, err := lc.WatchIPNBus(ctx, ipn.NotifyInitialState|ipn.NotifyInitialStatus)
		if err != nil {
			if !sleepBackoff() {
				return
			}
			continue
		}

		gotEvent := false
		for {
			notify, err := watcher.Next()
			if err != nil {
				_ = watcher.Close()
				break
			}
			gotEvent = true
			backoff = 250 * time.Millisecond

			if notify.BrowseToURL != nil {
				lastAuthURL = strings.TrimSpace(*notify.BrowseToURL)
			}
			if notify.ErrMessage != nil {
				lastErr = strings.TrimSpace(*notify.ErrMessage)
			}
			if notify.State != nil && *notify.State == ipn.Running {
				lastAuthURL = ""
				lastErr = ""
				loginKicked = false
			}
			if notify.State != nil || notify.BrowseToURL != nil || notify.InitialStatus != nil || notify.SelfChange != nil || notify.ErrMessage != nil {
				snap, updated := n.refreshStatus(ctx, gen, lc, cfg, notify.State, lastAuthURL, lastErr)
				if updated && snap.State == "running" {
					lastAuthURL = ""
					lastErr = ""
					loginKicked = false
				}
				// Never call StartLoginInteractive while BackendState is NoState/Starting:
				// LocalBackend starts in NoState while restoring a saved node key via non-interactive
				// LoginDefault, and StartLoginInteractive forces key regeneration (re-authentication).
				// Only kick interactive login once per NeedsLogin episode when no AuthURL is available.
				if updated && snap.State == "needs_login" && snap.AuthURL == "" && lastAuthURL == "" && cfg.AuthKey == "" && !loginKicked {
					loginKicked = true
					n.bgWG.Add(1)
					go func() {
						defer n.bgWG.Done()
						loginCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
						defer cancel()
						_ = lc.StartLoginInteractive(loginCtx)
					}()
				}
			}
		}

		if !gotEvent || ctx.Err() == nil {
			if !sleepBackoff() {
				return
			}
		}
	}
}

func (n *Node) refreshStatus(
	ctx context.Context,
	gen uint64,
	lc ipnClient,
	cfg Config,
	notifiedState *ipn.State,
	browseURL string,
	errMsg string,
) (StatusSnapshot, bool) {
	if ctx.Err() != nil || !n.isCurrentGen(gen) {
		return StatusSnapshot{}, false
	}
	queryCtx, cancel := context.WithTimeout(ctx, 3*time.Second)
	defer cancel()

	snap := StatusSnapshot{
		State:      "starting",
		Hostname:   cfg.Hostname,
		ControlURL: cfg.ControlURL,
		Error:      errMsg,
	}

	st, err := lc.StatusWithoutPeers(queryCtx)
	if ctx.Err() != nil || !n.isCurrentGen(gen) {
		return StatusSnapshot{}, false
	}
	if err == nil && st != nil {
		snap.State = mapBackendState(st.BackendState)
		if st.AuthURL != "" {
			snap.AuthURL = st.AuthURL
		}
		if st.Self != nil {
			for _, ip := range st.Self.TailscaleIPs {
				if ip.IsValid() {
					snap.IPs = append(snap.IPs, ip.Unmap().String())
				}
			}
			dns := strings.TrimSuffix(strings.TrimSpace(st.Self.DNSName), ".")
			if dns != "" {
				snap.DNSName = strings.ToLower(dns)
			}
		}
		if st.CurrentTailnet != nil {
			tn := strings.TrimSuffix(strings.TrimSpace(st.CurrentTailnet.Name), ".")
			if tn != "" {
				snap.TailnetName = tn
			}
			suffix := strings.ToLower(strings.Trim(strings.TrimSpace(st.CurrentTailnet.MagicDNSSuffix), "."))
			if suffix != "" {
				n.mu.Lock()
				if n.gen == gen {
					n.magicSuffix = suffix
				}
				n.mu.Unlock()
			}
		}
		if snap.Error == "" && snap.State != "running" && len(st.Health) > 0 {
			snap.Error = strings.TrimSpace(st.Health[0])
		}
	} else if notifiedState != nil {
		snap.State = mapIPNState(*notifiedState)
	} else if errMsg != "" {
		snap.State = "error"
	} else {
		// StatusWithoutPeers failed during shutdown or transient probe without a state event;
		// do not clobber the current status with a synthetic "starting" snapshot.
		return StatusSnapshot{}, false
	}

	if snap.State == "needs_login" && snap.AuthURL == "" && browseURL != "" {
		snap.AuthURL = browseURL
	}
	if snap.State == "running" {
		snap.AuthURL = ""
		snap.Error = ""
	}
	n.setStatusForGen(gen, snap)
	return snap, true
}

func (n *Node) isCurrentGen(gen uint64) bool {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.gen == gen
}

func (n *Node) setStatusForGen(gen uint64, next StatusSnapshot) {
	n.mu.Lock()
	if n.gen != gen {
		n.mu.Unlock()
		return
	}
	changed := !statusEqual(n.status, next)
	n.status = next
	cb := n.onStatus
	n.mu.Unlock()
	if changed && cb != nil {
		cb(next)
	}
}

func (n *Node) setStatus(next StatusSnapshot) {
	n.mu.Lock()
	changed := !statusEqual(n.status, next)
	n.status = next
	cb := n.onStatus
	n.mu.Unlock()
	if changed && cb != nil {
		cb(next)
	}
}

func statusEqual(a, b StatusSnapshot) bool {
	if a.State != b.State ||
		a.AuthURL != b.AuthURL ||
		a.DNSName != b.DNSName ||
		a.TailnetName != b.TailnetName ||
		a.Hostname != b.Hostname ||
		a.ControlURL != b.ControlURL ||
		a.Error != b.Error ||
		len(a.IPs) != len(b.IPs) {
		return false
	}
	for i := range a.IPs {
		if a.IPs[i] != b.IPs[i] {
			return false
		}
	}
	return true
}

func mapBackendState(s string) string {
	switch s {
	case "Running":
		return "running"
	case "NeedsLogin":
		return "needs_login"
	case "NeedsMachineAuth":
		return "needs_machine_auth"
	case "Stopped":
		return "stopped"
	case "Starting", "NoState", "InUseOtherUser":
		return "starting"
	default:
		if s == "" {
			return "starting"
		}
		return strings.ToLower(s)
	}
}

func mapIPNState(st ipn.State) string {
	switch st {
	case ipn.Running:
		return "running"
	case ipn.NeedsLogin:
		return "needs_login"
	case ipn.NeedsMachineAuth:
		return "needs_machine_auth"
	case ipn.Stopped:
		return "stopped"
	default:
		return "starting"
	}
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
