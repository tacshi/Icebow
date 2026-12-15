package tsbridge

import (
	"context"
	"io"
	"net/netip"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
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
		node.watchLoop(ctx, gen, fc, Config{Hostname: "alton-mac"})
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
			DNSName:      "alton-mac.tail1234.ts.net.",
		},
	})
	fc.events <- ipn.Notify{State: statePtr(ipn.Running)}

	running := waitForStatus(t, updates, func(s StatusSnapshot) bool { return s.State == "running" })
	if len(running.IPs) != 1 || running.IPs[0] != "100.64.0.10" || running.DNSName != "alton-mac.tail1234.ts.net" {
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
		node.watchLoop(ctx, gen, fc, Config{Hostname: "alton-ios"})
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
			cfg:    Config{Hostname: "alton-mac"},
			status: &ipnstate.Status{BackendState: "NeedsLogin", AuthURL: "https://login.tailscale.com/a/already"},
		},
		{
			name:   "auth_key_configured",
			cfg:    Config{Hostname: "alton-mac", AuthKey: "tskey-auth-test"},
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
		func(context.Context) { order = append(order, "netmon") },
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

func TestRunNetworkChangeSequenceStopsWhenCancelled(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	var rebindCalled, statusCalled bool
	runNetworkChangeSequence(
		ctx,
		func(context.Context) { cancel() },
		func() { rebindCalled = true },
		func() {},
		func(context.Context) { statusCalled = true },
	)
	if rebindCalled || statusCalled {
		t.Fatalf("cancelled context must skip rebind (%v) and status (%v)", rebindCalled, statusCalled)
	}
}

func TestControllerHandlesNetworkChangeOp(t *testing.T) {
	ctrl := NewTestController(io.Discard, nil)
	resp := ctrl.handle(ControlRequest{ID: 42, Op: "network_change"})
	if !resp.OK || resp.ID != 42 {
		t.Fatalf("unexpected network_change response: %+v", resp)
	}
}
