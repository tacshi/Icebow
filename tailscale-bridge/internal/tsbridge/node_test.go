package tsbridge

import (
	"context"
	"errors"
	"io"
	"net"
	"net/netip"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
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
	onQuery    func() error // What a query of the status does before it is answered, if anything.
	loginErrs  []error      // What the next logins fail with, in order; once used up, they succeed.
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

func (c *fakeIPNClient) setOnQuery(onQuery func() error) {
	c.mu.Lock()
	c.onQuery = onQuery
	c.mu.Unlock()
}

func (c *fakeIPNClient) StatusWithoutPeers(_ context.Context) (*ipnstate.Status, error) {
	c.mu.Lock()
	st, onQuery := c.status, c.onQuery
	c.mu.Unlock()
	if onQuery != nil {
		if err := onQuery(); err != nil {
			return nil, err
		}
	}
	return st, nil
}

func (c *fakeIPNClient) StartLoginInteractive(_ context.Context) error {
	c.loginCalls.Add(1)
	select {
	case c.loginCh <- struct{}{}:
	default:
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if len(c.loginErrs) == 0 {
		return nil
	}
	err := c.loginErrs[0]
	c.loginErrs = c.loginErrs[1:]
	return err
}

// watchInTest runs node's watch loop against fc until stop, or the end of the test.
func watchInTest(t *testing.T, node *Node, fc *fakeIPNClient, cfg Config) (stop func()) {
	t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	node.mu.Lock()
	node.gen++
	gen := node.gen
	node.mu.Unlock()
	node.bgWG.Go(func() { node.watchLoop(ctx, gen, fc, cfg) })
	stop = func() {
		cancel()
		node.bgWG.Wait()
	}
	t.Cleanup(stop)
	return stop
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
	stop := watchInTest(t, node, fc, Config{Hostname: "icebow-mac"})

	// Simulate LocalBackend startup with persisted credentials: NoState -> Starting -> Running.
	fc.events <- ipn.Notify{State: statePtr(ipn.NoState)}
	waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "starting" })

	// Give any stray goroutine time to fire before control returns the netmap.
	time.Sleep(50 * time.Millisecond)
	if got := fc.loginCalls.Load(); got != 0 {
		stop()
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

	stop()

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
	stop := watchInTest(t, node, fc, Config{Hostname: "icebow-ios"})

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

	stop()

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
			stop := watchInTest(t, node, fc, tc.cfg)

			fc.events <- ipn.Notify{State: statePtr(ipn.NeedsLogin)}
			waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "needs_login" })
			time.Sleep(50 * time.Millisecond)

			stop()

			if got := fc.loginCalls.Load(); got != 0 {
				t.Fatalf("expected 0 StartLoginInteractive calls for %s, got %d", tc.name, got)
			}
		})
	}
}

func TestRunNetworkChangeSequenceOrdersNetMonRebindDERPControlReSTUNAndStatus(t *testing.T) {
	var order []string
	runNetworkChangeSequence(
		context.Background(),
		func(context.Context) { order = append(order, "netmon") },
		func() { order = append(order, "rebind") },
		func() { order = append(order, "break-derp") },
		func(context.Context) { order = append(order, "reset-control") },
		func() { order = append(order, "restun") },
		func(context.Context) { order = append(order, "status") },
	)
	want := []string{"netmon", "rebind", "break-derp", "reset-control", "restun", "status"}
	if !slices.Equal(order, want) {
		t.Fatalf("unexpected order: got %v, want %v", order, want)
	}
}

func TestRunNetworkChangeSequenceStopsWhenCancelled(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	var rebindCalled, breakCalled, resetCalled, statusCalled bool
	runNetworkChangeSequence(
		ctx,
		func(context.Context) { cancel() },
		func() { rebindCalled = true },
		func() { breakCalled = true },
		func(context.Context) { resetCalled = true },
		func() {},
		func(context.Context) { statusCalled = true },
	)
	if rebindCalled || breakCalled || resetCalled || statusCalled {
		t.Fatalf("cancelled context must skip rebind (%v), break (%v), reset (%v), and status (%v)",
			rebindCalled, breakCalled, resetCalled, statusCalled)
	}
}

func TestShouldSkipDebouncedNetworkChange(t *testing.T) {
	t0 := time.Now()
	if !shouldSkipDebouncedNetworkChange(1, 1, "pdp_ip0", "pdp_ip0", t0, t0.Add(500*time.Millisecond), false) {
		t.Fatal("duplicate automatic same-interface NetworkChange within debounce window must be skipped")
	}
	if shouldSkipDebouncedNetworkChange(1, 1, "pdp_ip0", "pdp_ip0", t0, t0.Add(500*time.Millisecond), true) {
		t.Fatal("explicit foreground/recovery NetworkChange must never be skipped by automatic debounce")
	}
	if shouldSkipDebouncedNetworkChange(1, 1, "pdp_ip0", "en0", t0, t0.Add(500*time.Millisecond), false) {
		t.Fatal("interface switch within debounce window must still run NetworkChange")
	}
	if shouldSkipDebouncedNetworkChange(1, 1, "pdp_ip0", "pdp_ip0", t0, t0.Add(networkChangeDebounce), false) {
		t.Fatal("NetworkChange after debounce window must run")
	}
	if shouldSkipDebouncedNetworkChange(1, 2, "pdp_ip0", "pdp_ip0", t0, t0.Add(100*time.Millisecond), false) {
		t.Fatal("new node generation must not be debounced by prior generation")
	}
}

func TestShouldResetControlClient(t *testing.T) {
	// Stalled startup states always reset controlclient regardless of explicit flag.
	for _, state := range []string{"Starting", "NoState", ""} {
		if !shouldResetControlClient(state, false, false) {
			t.Fatalf("state %q must reset controlclient", state)
		}
		if !shouldResetControlClient(state, true, false) {
			t.Fatalf("state %q must reset controlclient even if inMapPoll was stale", state)
		}
	}
	// Running resets when control long-poll is down or on explicit foreground/recovery NetworkChange.
	if !shouldResetControlClient("Running", false, false) {
		t.Fatal("Running without active map poll must reset controlclient")
	}
	if !shouldResetControlClient("Running", true, true) {
		t.Fatal("explicit NetworkChange on Running must reset potentially frozen controlclient")
	}
	if shouldResetControlClient("Running", true, false) {
		t.Fatal("automatic path change with healthy Running map poll should not force unnecessary controlclient reset")
	}
	// Logged-out / stopped states must never force controlclient reset.
	for _, state := range []string{"NeedsLogin", "NeedsMachineAuth", "Stopped"} {
		if shouldResetControlClient(state, false, true) {
			t.Fatalf("state %q must not reset controlclient", state)
		}
	}
}

func TestControllerHandlesNetworkChangeOp(t *testing.T) {
	ctrl := newTestController(io.Discard, nil)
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

	// Wi-Fi Assist handoff: leaving home with Wi-Fi switch on promotes pdp_ip0 ahead of en0,
	// and returning home promotes en0 ahead of pdp_ip0. Both must switch and trigger NetworkChange.
	var wifiAssist pathMonitorState
	if chosen, got := wifiAssist.updateAt([]string{"en0", "pdp_ip0"}, true, t0); chosen != "en0" || got != pathActionPoll {
		t.Fatalf("home Wi-Fi + standby cellular: got (%q, %v), want (en0, pathActionPoll)", chosen, got)
	}
	if chosen, got := wifiAssist.updateAt([]string{"pdp_ip0", "en0"}, true, t0.Add(time.Second)); chosen != "pdp_ip0" || got != pathActionNetworkChange {
		t.Fatalf("Wi-Fi Assist to cellular: got (%q, %v), want (pdp_ip0, pathActionNetworkChange)", chosen, got)
	}
	if chosen, got := wifiAssist.updateAt([]string{"en0", "pdp_ip0"}, true, t0.Add(2*time.Second)); chosen != "en0" || got != pathActionNetworkChange {
		t.Fatalf("return to home Wi-Fi: got (%q, %v), want (en0, pathActionNetworkChange)", chosen, got)
	}
}

func TestPathMonitorStateDetectsHotspotAndWifiSubnetSwitchesOnSameInterface(t *testing.T) {
	t0 := time.Now()
	var state pathMonitorState
	currentIP := "192.168.1.50"
	lookup := func(name string) string {
		if name == "en0" {
			return currentIP
		}
		return ""
	}

	// Initial home Wi-Fi (en0, not expensive).
	if chosen, got := state.updateSnapshotAt([]string{"en0"}, true, false, lookup, t0); chosen != "en0" || got != pathActionPoll {
		t.Fatalf("initial home Wi-Fi: got (%q, %v), want (en0, pathActionPoll)", chosen, got)
	}

	// Same home Wi-Fi metadata update with unchanged IP and expensive=false only polls.
	if chosen, got := state.updateSnapshotAt([]string{"en0"}, true, false, lookup, t0.Add(time.Second)); chosen != "en0" || got != pathActionPoll {
		t.Fatalf("same home Wi-Fi: got (%q, %v), want (en0, pathActionPoll)", chosen, got)
	}

	// Switching Home Wi-Fi -> iPhone Personal Hotspot on en0: expensive flips false -> true
	// before DHCP finishes, then en0 gets 172.20.10.2 in the follow-up update. Both trigger NetworkChange.
	currentIP = ""
	if chosen, got := state.updateSnapshotAt([]string{"en0"}, true, true, lookup, t0.Add(2*time.Second)); chosen != "en0" || got != pathActionNetworkChange {
		t.Fatalf("hotspot switch (pre-DHCP): got (%q, %v), want (en0, pathActionNetworkChange)", chosen, got)
	}
	currentIP = "172.20.10.2"
	if chosen, got := state.updateSnapshotAt([]string{"en0"}, true, true, lookup, t0.Add(2300*time.Millisecond)); chosen != "en0" || got != pathActionNetworkChange {
		t.Fatalf("hotspot DHCP assigned: got (%q, %v), want (en0, pathActionNetworkChange)", chosen, got)
	}
	// Steady-state Hotspot update with same IP only polls.
	if chosen, got := state.updateSnapshotAt([]string{"en0"}, true, true, lookup, t0.Add(3*time.Second)); chosen != "en0" || got != pathActionPoll {
		t.Fatalf("steady hotspot: got (%q, %v), want (en0, pathActionPoll)", chosen, got)
	}

	// Switching Personal Hotspot -> another regular Wi-Fi (expensive true -> false) triggers NetworkChange.
	currentIP = "10.0.5.22"
	if chosen, got := state.updateSnapshotAt([]string{"en0"}, true, false, lookup, t0.Add(4*time.Second)); chosen != "en0" || got != pathActionNetworkChange {
		t.Fatalf("hotspot -> Wi-Fi: got (%q, %v), want (en0, pathActionNetworkChange)", chosen, got)
	}

	// Switching Wi-Fi A -> Wi-Fi B (both expensive=false, no unsatisfied gap) detects subnet/IP change.
	currentIP = "192.168.50.8"
	if chosen, got := state.updateSnapshotAt([]string{"en0"}, true, false, lookup, t0.Add(5*time.Second)); chosen != "en0" || got != pathActionNetworkChange {
		t.Fatalf("Wi-Fi A -> Wi-Fi B IP change: got (%q, %v), want (en0, pathActionNetworkChange)", chosen, got)
	}

	// Brief Wi-Fi drop (< 3s) returning to en0 triggers NetworkChange (unlike cellular 5G<->4G blip).
	if _, got := state.updateSnapshotAt(nil, false, false, lookup, t0.Add(6*time.Second)); got != pathActionNone {
		t.Fatalf("brief Wi-Fi offline: got %v, want pathActionNone", got)
	}
	if chosen, got := state.updateSnapshotAt([]string{"en0"}, true, false, lookup, t0.Add(6500*time.Millisecond)); chosen != "en0" || got != pathActionNetworkChange {
		t.Fatalf("brief Wi-Fi offline -> en0: got (%q, %v), want (en0, pathActionNetworkChange)", chosen, got)
	}

	// Debounce key distinguishes en0 pre-DHCP vs en0 with Hotspot IP within 2s window.
	if shouldSkipDebouncedNetworkChange(1, 1, "en0", "en0|172.20.10.2", t0, t0.Add(300*time.Millisecond), false) {
		t.Fatal("en0 IP acquisition within debounce window must not be skipped")
	}

	// IPv6 privacy host-suffix rotation within the same /64 prefix keeps the same signature.
	sigA := routableInterfaceAddrSignature([]net.Addr{
		&net.IPNet{IP: net.ParseIP("192.168.1.50"), Mask: net.CIDRMask(24, 32)},
		&net.IPNet{IP: net.ParseIP("2408:8207:1234:5678::1111"), Mask: net.CIDRMask(64, 128)},
	})
	sigB := routableInterfaceAddrSignature([]net.Addr{
		&net.IPNet{IP: net.ParseIP("192.168.1.50"), Mask: net.CIDRMask(24, 32)},
		&net.IPNet{IP: net.ParseIP("2408:8207:1234:5678::9999"), Mask: net.CIDRMask(64, 128)},
	})
	if sigA != sigB {
		t.Fatalf("IPv6 privacy suffix rotation changed signature: %q vs %q", sigA, sigB)
	}
	sigHotspot := routableInterfaceAddrSignature([]net.Addr{
		&net.IPNet{IP: net.ParseIP("172.20.10.2"), Mask: net.CIDRMask(28, 32)},
	})
	if sigHotspot == sigA {
		t.Fatalf("hotspot IPv4 must differ from home Wi-Fi signature: %q", sigHotspot)
	}
}

func TestParseAndFilterPathInterfacesExcludesNonInternetAndLinkLocalOnly(t *testing.T) {
	parsed := parsePathInterfaces("lo0,awdl0,llw0,ipsec0,ap1,anpi0,bridge0,en0,pdp_ip0,utun4,en0")
	wantParsed := []string{"en0", "pdp_ip0", "utun4"}
	if !slices.Equal(parsed, wantParsed) {
		t.Fatalf("parsePathInterfaces: got %v, want %v", parsed, wantParsed)
	}

	// Link-local-only en0 (Wi-Fi switch ON, unassociated) must be skipped in favor of routable pdp_ip0.
	if hasUsableInterfaceAddr([]net.Addr{
		&net.IPNet{IP: net.ParseIP("fe80::1234:5678"), Mask: net.CIDRMask(64, 128)},
		&net.IPNet{IP: net.ParseIP("127.0.0.1"), Mask: net.CIDRMask(8, 32)},
	}) {
		t.Fatal("link-local and loopback addresses must not count as usable routable IPs")
	}
	if !hasUsableInterfaceAddr([]net.Addr{
		&net.IPNet{IP: net.ParseIP("fe80::1234:5678"), Mask: net.CIDRMask(64, 128)},
		&net.IPNet{IP: net.ParseIP("100.64.10.20"), Mask: net.CIDRMask(10, 32)},
	}) {
		t.Fatal("cellular CGNAT IPv4 must count as usable routable IP")
	}
	if !hasUsableInterfaceAddr([]net.Addr{
		&net.IPNet{IP: net.ParseIP("2408:8207::1"), Mask: net.CIDRMask(64, 128)},
	}) {
		t.Fatal("global IPv6 must count as usable routable IP")
	}

	usable := filterUsablePathInterfaces([]string{"en0", "pdp_ip0"}, func(name string) bool {
		return name == "pdp_ip0"
	})
	if !slices.Equal(usable, []string{"pdp_ip0"}) {
		t.Fatalf("filterUsablePathInterfaces: got %v, want [pdp_ip0]", usable)
	}

	// If no interface reports a usable IP yet, fall back to the filtered candidate list.
	fallback := filterUsablePathInterfaces([]string{"en0", "pdp_ip0"}, func(string) bool { return false })
	if !slices.Equal(fallback, []string{"en0", "pdp_ip0"}) {
		t.Fatalf("filterUsablePathInterfaces fallback: got %v, want [en0 pdp_ip0]", fallback)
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

// A login that could not be started must be reported and asked for again: tailscaled says nothing
// more on its bus while it waits for a login that never began.
func TestWatchLoopReportsAndRetriesALoginThatFailsToStart(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		node := NewNode(nil, func(string, ...any) {})
		fc := newFakeIPNClient(&ipnstate.Status{BackendState: "NeedsLogin"})
		fc.loginErrs = []error{errors.New("control is unreachable"), errors.New("control is unreachable")}
		watchInTest(t, node, fc, Config{Hostname: "icebow-mac"})

		fc.events <- ipn.Notify{State: statePtr(ipn.NeedsLogin)}
		synctest.Wait()
		if st := node.Status(); st.State != "needs_login" || !strings.Contains(st.Error, "control is unreachable") {
			t.Fatalf("a failed login is not reported: %+v", st)
		}

		// Another event while it waits to try again neither hides the error nor asks a second time.
		fc.events <- ipn.Notify{SelfChange: &tailcfg.Node{}}
		synctest.Wait()
		if st := node.Status(); !strings.Contains(st.Error, "control is unreachable") {
			t.Fatalf("the next event hid why the login failed: %+v", st)
		}
		if got := fc.loginCalls.Load(); got != 1 {
			t.Fatalf("expected 1 login before the wait is over, got %d", got)
		}

		time.Sleep(time.Minute)
		if got := fc.loginCalls.Load(); got != 3 {
			t.Fatalf("expected the login to be asked for until the third succeeds, got %d calls", got)
		}
		if st := node.Status(); st.State != "needs_login" || st.Error != "" {
			t.Fatalf("the error outlived the failure: %+v", st)
		}
	})
}

// failedLogin is a node in test that waits for a sign-in page, which it could not ask for yet.
func failedLogin(t *testing.T, failures int) (*Node, *fakeIPNClient) {
	t.Helper()
	node := NewNode(nil, func(string, ...any) {})
	fc := newFakeIPNClient(&ipnstate.Status{BackendState: "NeedsLogin"})
	fc.loginErrs = slices.Repeat([]error{errors.New("control is unreachable")}, failures)
	watchInTest(t, node, fc, Config{Hostname: "icebow-mac"})
	fc.events <- ipn.Notify{State: statePtr(ipn.NeedsLogin)}
	synctest.Wait()
	if st := node.Status(); !strings.Contains(st.Error, "control is unreachable") {
		t.Fatalf("a failed login is not reported: %+v", st)
	}
	return node, fc
}

// Once there is a page to sign in at, however it came to be, nobody has to ask for one any more, and
// why that failed before is no news.
func TestWatchLoopAsksForNoLoginOnceThereIsAPage(t *testing.T) {
	const page = "https://login.tailscale.com/a/example123"
	for name, notify := range map[string]ipn.Notify{
		"told on the bus":   {BrowseToURL: new(page)},
		"found as it looks": {SelfChange: &tailcfg.Node{}},
	} {
		t.Run(name, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				node, fc := failedLogin(t, 10)
				if notify.BrowseToURL == nil {
					fc.setStatus(&ipnstate.Status{BackendState: "NeedsLogin", AuthURL: page})
				}
				fc.events <- notify
				synctest.Wait()
				if st := node.Status(); st.AuthURL != page || st.Error != "" {
					t.Fatalf("an old failure stands beside the page: %+v", st)
				}
				time.Sleep(time.Minute)
				if got := fc.loginCalls.Load(); got != 1 {
					t.Fatalf("it asked %d times, though there is a page", got)
				}
				if st := node.Status(); st.AuthURL != page || st.Error != "" {
					t.Fatalf("the status changed with nothing new: %+v", st)
				}
			})
		})
	}
}

// A node that waits for something else asks for no page, and for one again once it needs one again.
func TestWatchLoopAsksForALoginEachTimeOneIsNeeded(t *testing.T) {
	for _, between := range []ipn.State{ipn.NeedsMachineAuth, ipn.Starting, ipn.Stopped} {
		t.Run(between.String(), func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				node, fc := failedLogin(t, 1)
				fc.setStatus(&ipnstate.Status{BackendState: between.String()})
				fc.events <- ipn.Notify{State: new(between)}
				time.Sleep(time.Minute)
				if st := node.Status(); st.Error != "" {
					t.Fatalf("it still tells of the login: %+v", st)
				}
				if got := fc.loginCalls.Load(); got != 1 {
					t.Fatalf("it asked %d times, though none is needed", got)
				}

				fc.setStatus(&ipnstate.Status{BackendState: "NeedsLogin"})
				fc.events <- ipn.Notify{State: new(ipn.NeedsLogin)}
				synctest.Wait()
				if got := fc.loginCalls.Load(); got != 2 {
					t.Fatalf("it needs a login again, and asked %d times in all", got)
				}
			})
		})
	}
}

// A page is good for one sign-in: the next needs one of its own.
func TestWatchLoopForgetsThePageOfTheSignInBefore(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		node, fc := failedLogin(t, 1)
		fc.events <- ipn.Notify{BrowseToURL: new("https://login.tailscale.com/a/before")}
		fc.setStatus(&ipnstate.Status{BackendState: "NeedsMachineAuth"})
		fc.events <- ipn.Notify{State: new(ipn.NeedsMachineAuth)}
		synctest.Wait()
		fc.setStatus(&ipnstate.Status{BackendState: "NeedsLogin"})
		fc.events <- ipn.Notify{State: new(ipn.NeedsLogin)}
		synctest.Wait()
		if st := node.Status(); st.State != "needs_login" || st.AuthURL != "" {
			t.Fatalf("it shows a page that is used up: %+v", st)
		}
	})
}

// What comes of the login while the status is being asked for is newer than what was known before.
func TestWatchLoopTellsNoFailureThatIsOverByTheTimeTheStatusIsKnown(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		node, fc := failedLogin(t, 1)
		fc.setOnQuery(func() error {
			time.Sleep(2 * time.Second) // The login is tried again after one, and goes well.
			return nil
		})
		fc.events <- ipn.Notify{SelfChange: &tailcfg.Node{}}
		time.Sleep(time.Minute)
		if got := fc.loginCalls.Load(); got != 2 {
			t.Fatalf("expected 2 logins, got %d", got)
		}
		if st := node.Status(); st.State != "needs_login" || st.Error != "" {
			t.Fatalf("the failure is told after it is over: %+v", st)
		}
	})
}

// Nothing but the node itself says that it needs no login any more, and a look at it after the network
// changed hides nothing.
func TestALoginGoesOnWhileNobodyCanTellTheState(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		node, fc := failedLogin(t, 2)
		node.refreshStatus(t.Context(), node.gen, fc, Config{}, nil, "", "")
		if st := node.Status(); !strings.Contains(st.Error, "control is unreachable") {
			t.Fatalf("a look at the status hid why the login failed: %+v", st)
		}
		fc.setOnQuery(func() error { return errors.New("busy") })
		fc.events <- ipn.Notify{ErrMessage: new("something else")}
		time.Sleep(time.Minute)
		if got := fc.loginCalls.Load(); got != 3 {
			t.Fatalf("it gave up after %d logins", got)
		}
	})
}

// Two changes at once must be told in the order Status() saw them, or the owner keeps showing the
// older one.
func TestStatusCallbacksArriveInTheOrderTheStatusChanged(t *testing.T) {
	var mu sync.Mutex
	var told []string
	telling := make(chan struct{})
	node := NewNode(func(s StatusSnapshot) {
		if s.State == "starting" {
			close(telling)
			time.Sleep(50 * time.Millisecond) // A reader that is slow to take the first one.
		}
		mu.Lock()
		told = append(told, s.State)
		mu.Unlock()
	}, func(string, ...any) {})

	var wg sync.WaitGroup
	wg.Go(func() { node.setStatus(StatusSnapshot{State: "starting"}) })
	<-telling
	node.setStatus(StatusSnapshot{State: "running"})
	wg.Wait()

	if now := node.Status().State; !slices.Equal(told, []string{"starting", "running"}) || now != "running" {
		t.Fatalf("told %v, while the status is %q", told, now)
	}
}
