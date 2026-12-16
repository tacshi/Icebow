package tsbridge

import (
	"context"
	"io"
	"net/netip"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/types/key"
)

type fakeIPNWatcher struct {
	ctx    context.Context
	events <-chan ipn.Notify
}

func (w *fakeIPNWatcher) Next() (ipn.Notify, error) {
	select {
	case <-w.ctx.Done():
		return ipn.Notify{}, w.ctx.Err()
	case ev, ok := <-w.events:
		if !ok {
			return ipn.Notify{}, io.EOF
		}
		return ev, nil
	}
}

func (w *fakeIPNWatcher) Close() error { return nil }

type fakeIPNClient struct {
	events chan ipn.Notify

	mu         sync.Mutex
	status     *ipnstate.Status
	loginCalls atomic.Int32
	loginCh    chan struct{}
}

func newFakeIPNClient(initial *ipnstate.Status) *fakeIPNClient {
	return &fakeIPNClient{
		events:  make(chan ipn.Notify, 16),
		status:  initial,
		loginCh: make(chan struct{}, 16),
	}
}

func (c *fakeIPNClient) setStatus(st *ipnstate.Status) {
	c.mu.Lock()
	c.status = st
	c.mu.Unlock()
}

func (c *fakeIPNClient) WatchIPNBus(ctx context.Context, _ ipn.NotifyWatchOpt) (ipnBusWatcher, error) {
	return &fakeIPNWatcher{ctx: ctx, events: c.events}, nil
}

func (c *fakeIPNClient) StatusWithoutPeers(_ context.Context) (*ipnstate.Status, error) {
	c.mu.Lock()
	st := c.status
	c.mu.Unlock()
	return st, nil
}

func (c *fakeIPNClient) StartLoginInteractive(_ context.Context) error {
	c.loginCalls.Add(1)
	select {
	case c.loginCh <- struct{}{}:
	default:
	}
	return nil
}

func statePtr(st ipn.State) *ipn.State { return &st }
func strPtr(s string) *string          { return &s }

func waitForStatus(t *testing.T, ch <-chan StatusSnapshot, pred func(StatusSnapshot) bool) StatusSnapshot {
	t.Helper()
	deadline := time.After(3 * time.Second)
	for {
		select {
		case snap := <-ch:
			if pred(snap) {
				return snap
			}
		case <-deadline:
			t.Fatal("timed out waiting for expected StatusSnapshot")
		}
	}
}

func TestWatchLoopDoesNotForceInteractiveLoginDuringNoStateStartup(t *testing.T) {
	updates := make(chan StatusSnapshot, 16)
	node := NewNode(func(s StatusSnapshot) {
		updates <- s
	}, func(string, ...any) {})

	fc := newFakeIPNClient(&ipnstate.Status{BackendState: "NoState"})
	ctx, cancel := context.WithCancel(context.Background())

	node.mu.Lock()
	node.gen = 1
	gen := node.gen
	node.mu.Unlock()

	node.bgWG.Add(1)
	go func() {
		defer node.bgWG.Done()
		node.watchLoop(ctx, gen, fc, Config{Hostname: "icebow-mac"})
	}()

	// Simulate LocalBackend startup with persisted credentials: NoState -> Starting -> Running.
	fc.events <- ipn.Notify{State: statePtr(ipn.NoState)}
	waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "starting" })

	// Give any stray goroutine time to fire before control returns the netmap.
	time.Sleep(50 * time.Millisecond)
	if got := fc.loginCalls.Load(); got != 0 {
		cancel()
		node.bgWG.Wait()
		t.Fatalf("expected 0 StartLoginInteractive calls during NoState startup, got %d", got)
	}

	fc.setStatus(&ipnstate.Status{BackendState: "Starting"})
	fc.events <- ipn.Notify{State: statePtr(ipn.Starting)}

	fc.setStatus(&ipnstate.Status{
		BackendState: "Running",
		Self: &ipnstate.PeerStatus{
			TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.64.0.10")},
			DNSName:      "icebow-mac.tail1234.ts.net.",
		},
	})
	fc.events <- ipn.Notify{State: statePtr(ipn.Running)}

	running := waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "running" })
	if len(running.IPs) != 1 || running.IPs[0] != "100.64.0.10" || running.DNSName != "icebow-mac.tail1234.ts.net" {
		t.Fatalf("unexpected running snapshot: %+v", running)
	}

	cancel()
	node.bgWG.Wait()

	if got := fc.loginCalls.Load(); got != 0 {
		t.Fatalf("expected 0 StartLoginInteractive calls for persisted login, got %d", got)
	}
}

func TestWatchLoopKicksInteractiveLoginOncePerNeedsLoginEpisode(t *testing.T) {
	updates := make(chan StatusSnapshot, 16)
	node := NewNode(func(s StatusSnapshot) {
		updates <- s
	}, func(string, ...any) {})

	fc := newFakeIPNClient(&ipnstate.Status{BackendState: "NoState"})
	ctx, cancel := context.WithCancel(context.Background())

	node.mu.Lock()
	node.gen = 1
	gen := node.gen
	node.mu.Unlock()

	node.bgWG.Add(1)
	go func() {
		defer node.bgWG.Done()
		node.watchLoop(ctx, gen, fc, Config{Hostname: "icebow-ios"})
	}()

	// Initial NoState must not kick interactive login.
	fc.events <- ipn.Notify{State: statePtr(ipn.NoState)}
	waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "starting" })
	if got := fc.loginCalls.Load(); got != 0 {
		t.Fatalf("expected 0 StartLoginInteractive calls in NoState, got %d", got)
	}

	// Control reports expired/revoked key -> transitions to NeedsLogin without AuthURL.
	fc.setStatus(&ipnstate.Status{BackendState: "NeedsLogin"})
	fc.events <- ipn.Notify{State: statePtr(ipn.NeedsLogin)}
	// A duplicate NeedsLogin before BrowseToURL arrives must not kick a second time.
	fc.events <- ipn.Notify{State: statePtr(ipn.NeedsLogin)}

	select {
	case <-fc.loginCh:
	case <-time.After(3 * time.Second):
		t.Fatal("timed out waiting for StartLoginInteractive on NeedsLogin")
	}
	time.Sleep(50 * time.Millisecond)
	if got := fc.loginCalls.Load(); got != 1 {
		t.Fatalf("expected exactly 1 StartLoginInteractive call for NeedsLogin episode, got %d", got)
	}

	// Control delivers BrowseToURL.
	authURL := "https://login.tailscale.com/a/example123"
	fc.setStatus(&ipnstate.Status{BackendState: "NeedsLogin", AuthURL: authURL})
	fc.events <- ipn.Notify{BrowseToURL: strPtr(authURL)}
	gotURL := waitForStatus(t, updates, func(s StatusSnapshot) bool {
		return s.State == "needs_login" && s.AuthURL == authURL
	})
	if gotURL.AuthURL != authURL {
		t.Fatalf("unexpected auth URL: %+v", gotURL)
	}

	// User finishes sign-in -> Running resets loginKicked so a future expiry can prompt again.
	fc.setStatus(&ipnstate.Status{BackendState: "Running"})
	fc.events <- ipn.Notify{State: statePtr(ipn.Running)}
	waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "running" })

	// Later key expiry transitions Running -> NeedsLogin without AuthURL -> kicks once more.
	fc.setStatus(&ipnstate.Status{BackendState: "NeedsLogin"})
	fc.events <- ipn.Notify{State: statePtr(ipn.NeedsLogin)}
	select {
	case <-fc.loginCh:
	case <-time.After(3 * time.Second):
		t.Fatal("timed out waiting for second StartLoginInteractive after re-expiry")
	}

	cancel()
	node.bgWG.Wait()

	if got := fc.loginCalls.Load(); got != 2 {
		t.Fatalf("expected 2 total StartLoginInteractive calls across two NeedsLogin episodes, got %d", got)
	}
}

func TestWatchLoopSkipsInteractiveLoginWhenAuthURLPresentOrAuthKeySet(t *testing.T) {
	cases := []struct {
		name   string
		cfg    Config
		status *ipnstate.Status
	}{
		{
			name:   "existing_auth_url",
			cfg:    Config{Hostname: "icebow-mac"},
			status: &ipnstate.Status{BackendState: "NeedsLogin", AuthURL: "https://login.tailscale.com/a/already"},
		},
		{
			name:   "auth_key_configured",
			cfg:    Config{Hostname: "icebow-mac", AuthKey: "tskey-auth-test"},
			status: &ipnstate.Status{BackendState: "NeedsLogin"},
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			updates := make(chan StatusSnapshot, 16)
			node := NewNode(func(s StatusSnapshot) {
				updates <- s
			}, func(string, ...any) {})

			fc := newFakeIPNClient(tc.status)
			ctx, cancel := context.WithCancel(context.Background())

			node.mu.Lock()
			node.gen = 1
			gen := node.gen
			node.mu.Unlock()

			node.bgWG.Add(1)
			go func() {
				defer node.bgWG.Done()
				node.watchLoop(ctx, gen, fc, tc.cfg)
			}()

			fc.events <- ipn.Notify{State: statePtr(ipn.NeedsLogin)}
			waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "needs_login" })
			time.Sleep(50 * time.Millisecond)

			cancel()
			node.bgWG.Wait()

			if got := fc.loginCalls.Load(); got != 0 {
				t.Fatalf("expected 0 StartLoginInteractive calls for %s, got %d", tc.name, got)
			}
		})
	}
}

func TestRunNetworkChangeSequenceOrdersNetMonBeforeRebindAndStatus(t *testing.T) {
	var order []string
	runNetworkChangeSequence(
		context.Background(),
		func(context.Context) bool {
			order = append(order, "netmon")
			return false
		},
		func() { order = append(order, "rebind") },
		func() { order = append(order, "restun") },
		func(context.Context) { order = append(order, "status") },
	)
	want := []string{"netmon", "rebind", "restun", "status"}
	if len(order) != len(want) {
		t.Fatalf("unexpected step count: got %v, want %v", order, want)
	}
	for i := range want {
		if order[i] != want[i] {
			t.Fatalf("unexpected order at %d: got %v, want %v", i, order, want)
		}
	}
}

func TestRunNetworkChangeSequenceSkipsDuplicateRebindWhenNetMonHandledMajorChange(t *testing.T) {
	var order []string
	runNetworkChangeSequence(
		context.Background(),
		func(context.Context) bool {
			order = append(order, "netmon-major")
			return true
		},
		func() { order = append(order, "rebind") },
		func() { order = append(order, "restun") },
		func(context.Context) { order = append(order, "status") },
	)
	want := []string{"netmon-major", "status"}
	if len(order) != len(want) {
		t.Fatalf("unexpected step count: got %v, want %v", order, want)
	}
	for i := range want {
		if order[i] != want[i] {
			t.Fatalf("unexpected order at %d: got %v, want %v", i, order, want)
		}
	}
}

func TestRunNetworkChangeSequenceStopsWhenCancelled(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	var rebindCalled, statusCalled bool
	runNetworkChangeSequence(
		ctx,
		func(context.Context) bool {
			cancel()
			return false
		},
		func() { rebindCalled = true },
		func() {},
		func(context.Context) { statusCalled = true },
	)
	if rebindCalled || statusCalled {
		t.Fatalf("cancelled context must skip rebind (%v) and status (%v)", rebindCalled, statusCalled)
	}
}

func TestShouldSkipDebouncedNetworkChange(t *testing.T) {
	t0 := time.Now()
	if !shouldSkipDebouncedNetworkChange(1, 1, "pdp_ip0", "pdp_ip0", t0, t0.Add(500*time.Millisecond)) {
		t.Fatal("duplicate same-interface NetworkChange within debounce window must be skipped")
	}
	if shouldSkipDebouncedNetworkChange(1, 1, "pdp_ip0", "en0", t0, t0.Add(500*time.Millisecond)) {
		t.Fatal("interface switch within debounce window must still run NetworkChange")
	}
	if shouldSkipDebouncedNetworkChange(1, 1, "pdp_ip0", "pdp_ip0", t0, t0.Add(networkChangeDebounce)) {
		t.Fatal("NetworkChange after debounce window must run")
	}
	if shouldSkipDebouncedNetworkChange(1, 2, "pdp_ip0", "pdp_ip0", t0, t0.Add(100*time.Millisecond)) {
		t.Fatal("new node generation must not be debounced by prior generation")
	}
}

func TestControllerHandlesNetworkChangeOp(t *testing.T) {
	ctrl := NewTestController(io.Discard, nil)
	resp := ctrl.handle(ControlRequest{ID: 42, Op: "network_change"})
	if !resp.OK || resp.ID != 42 {
		t.Fatalf("unexpected network_change response: %+v", resp)
	}
}

func TestPathMonitorStateClassifiesInitialSameInterfaceAndRouteSwitches(t *testing.T) {
	var state pathMonitorState
	t0 := time.Now()

	// Cold-start satisfied route must poll netmon so DefaultRouteInterface is populated immediately.
	if chosen, got := state.updateAt([]string{"en0"}, true, t0); chosen != "en0" || got != pathActionPoll {
		t.Fatalf("initial satisfied en0: got (%q, %v), want (en0, pathActionPoll)", chosen, got)
	}

	// Same-interface path updates (e.g. 4G <-> 5G handoff or IP renewal on pdp_ip0) poll netmon.
	if chosen, got := state.updateAt([]string{"en0"}, true, t0.Add(time.Second)); chosen != "en0" || got != pathActionPoll {
		t.Fatalf("same-interface update: got (%q, %v), want (en0, pathActionPoll)", chosen, got)
	}

	// Switching interfaces (Wi-Fi -> Cellular or VPN utun toggle) triggers full NetworkChange.
	if chosen, got := state.updateAt([]string{"pdp_ip0"}, true, t0.Add(2*time.Second)); chosen != "pdp_ip0" || got != pathActionNetworkChange {
		t.Fatalf("en0 -> pdp_ip0: got (%q, %v), want (pdp_ip0, pathActionNetworkChange)", chosen, got)
	}
	if chosen, got := state.updateAt([]string{"pdp_ip0"}, true, t0.Add(3*time.Second)); chosen != "pdp_ip0" || got != pathActionPoll {
		t.Fatalf("4G <-> 5G on pdp_ip0: got (%q, %v), want (pdp_ip0, pathActionPoll)", chosen, got)
	}

	// Dual-PDP cellular (pdp_ip1 appearing alongside pdp_ip0) must keep pdp_ip0 and only poll.
	if chosen, got := state.updateAt([]string{"pdp_ip1", "pdp_ip0"}, true, t0.Add(4*time.Second)); chosen != "pdp_ip0" || got != pathActionPoll {
		t.Fatalf("dual PDP churn: got (%q, %v), want (pdp_ip0, pathActionPoll)", chosen, got)
	}

	// Turning VPN on (new utun4 ahead of pdp_ip0) switches to utun4 and triggers NetworkChange.
	if chosen, got := state.updateAt([]string{"utun4", "pdp_ip0"}, true, t0.Add(5*time.Second)); chosen != "utun4" || got != pathActionNetworkChange {
		t.Fatalf("VPN enable: got (%q, %v), want (utun4, pathActionNetworkChange)", chosen, got)
	}
	// Reordering already-present interfaces [utun4, pdp_ip0] -> [pdp_ip0, utun4] must NOT flap.
	if chosen, got := state.updateAt([]string{"pdp_ip0", "utun4"}, true, t0.Add(6*time.Second)); chosen != "utun4" || got != pathActionPoll {
		t.Fatalf("VPN+cellular reorder: got (%q, %v), want (utun4, pathActionPoll)", chosen, got)
	}
	// Turning VPN off (utun4 disappears) switches back to pdp_ip0 and triggers NetworkChange.
	if chosen, got := state.updateAt([]string{"pdp_ip0"}, true, t0.Add(7*time.Second)); chosen != "pdp_ip0" || got != pathActionNetworkChange {
		t.Fatalf("VPN disable: got (%q, %v), want (pdp_ip0, pathActionNetworkChange)", chosen, got)
	}

	// Brief 5G <-> 4G unsatisfied blip (< 3s) returning on the same interface must only poll netmon,
	// not tear down healthy DERP/UDP sockets with a forced Rebind.
	if _, got := state.updateAt(nil, false, t0.Add(8*time.Second)); got != pathActionNone {
		t.Fatalf("brief offline start: got %v, want pathActionNone", got)
	}
	if chosen, got := state.updateAt([]string{"pdp_ip0"}, true, t0.Add(8*time.Second+800*time.Millisecond)); chosen != "pdp_ip0" || got != pathActionPoll {
		t.Fatalf("brief offline -> same pdp_ip0: got (%q, %v), want (pdp_ip0, pathActionPoll)", chosen, got)
	}

	// Sustained offline (>= 3s) returning on the same interface triggers full NetworkChange.
	if _, got := state.updateAt(nil, false, t0.Add(10*time.Second)); got != pathActionNone {
		t.Fatalf("sustained offline start: got %v, want pathActionNone", got)
	}
	if chosen, got := state.updateAt([]string{"pdp_ip0"}, true, t0.Add(10*time.Second+briefOfflineThreshold)); chosen != "pdp_ip0" || got != pathActionNetworkChange {
		t.Fatalf("sustained offline -> pdp_ip0: got (%q, %v), want (pdp_ip0, pathActionNetworkChange)", chosen, got)
	}

	// Brief offline followed by a different interface (pdp_ip0 -> en0) still triggers NetworkChange.
	if _, got := state.updateAt(nil, false, t0.Add(15*time.Second)); got != pathActionNone {
		t.Fatalf("switch offline start: got %v, want pathActionNone", got)
	}
	if chosen, got := state.updateAt([]string{"en0"}, true, t0.Add(15*time.Second+200*time.Millisecond)); chosen != "en0" || got != pathActionNetworkChange {
		t.Fatalf("brief offline -> en0: got (%q, %v), want (en0, pathActionNetworkChange)", chosen, got)
	}

	// Cold start while offline -> later first online interface triggers NetworkChange.
	var offlineFirst pathMonitorState
	if _, got := offlineFirst.updateAt(nil, false, t0); got != pathActionNone {
		t.Fatalf("cold offline: got %v, want pathActionNone", got)
	}
	if chosen, got := offlineFirst.updateAt([]string{"pdp_ip0"}, true, t0.Add(500*time.Millisecond)); chosen != "pdp_ip0" || got != pathActionNetworkChange {
		t.Fatalf("cold offline -> online: got (%q, %v), want (pdp_ip0, pathActionNetworkChange)", chosen, got)
	}
}

func TestResolveTailnetPeerIPFromStatusRequiresRunningBackend(t *testing.T) {
	peerIP := netip.MustParseAddr("100.88.12.34")
	peerKey := key.NewNode().Public()

	for _, state := range []string{"Starting", "NeedsLogin", "Stopped", "NoState"} {
		_, err := resolveTailnetPeerIPFromStatus(&ipnstate.Status{BackendState: state}, peerIP.String())
		if err == nil || !strings.Contains(strings.ToLower(err.Error()), "built-in tailscale is not running") {
			t.Fatalf("state %s: expected not-running error, got %v", state, err)
		}
	}

	running := &ipnstate.Status{
		BackendState: "Running",
		Peer: map[key.NodePublic]*ipnstate.PeerStatus{
			peerKey: {
				DNSName:      "icebow-rockymac.tail1234.ts.net.",
				TailscaleIPs: []netip.Addr{peerIP},
			},
		},
	}
	gotIP, err := resolveTailnetPeerIPFromStatus(running, peerIP.String())
	if err != nil || gotIP != peerIP {
		t.Fatalf("resolve by IP: got (%v, %v), want (%v, nil)", gotIP, err, peerIP)
	}
	gotDNS, err := resolveTailnetPeerIPFromStatus(running, "icebow-rockymac.tail1234.ts.net")
	if err != nil || gotDNS != peerIP {
		t.Fatalf("resolve by DNS: got (%v, %v), want (%v, nil)", gotDNS, err, peerIP)
	}
}
