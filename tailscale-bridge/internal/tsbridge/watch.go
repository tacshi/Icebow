package tsbridge

import (
	"cmp"
	"context"
	"strings"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
)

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

	// The node needs no sign-in now, and the next time it does, another.
	needsNoLogin := func() {
		lastAuthURL = ""
		n.endLogin()
	}
	defer n.endLogin()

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
				lastErr = ""
				needsNoLogin()
			}
			if notify.State != nil || notify.BrowseToURL != nil || notify.InitialStatus != nil || notify.SelfChange != nil || notify.ErrMessage != nil {
				snap, updated := n.refreshStatus(ctx, gen, lc, cfg, notify.State, lastAuthURL, lastErr)
				if !updated {
					continue
				}
				switch {
				case snap.State == "running":
					lastErr = ""
					needsNoLogin()
				case snap.State == "error": // Nobody could tell the state, so it may well need one still.
				case snap.State != "needs_login":
					needsNoLogin()
				case snap.AuthURL != "":
					n.stopLogin()
				case cfg.AuthKey == "":
					// Never call StartLoginInteractive while BackendState is NoState/Starting:
					// LocalBackend starts in NoState while restoring a saved node key via non-interactive
					// LoginDefault, and StartLoginInteractive forces key regeneration (re-authentication).
					// Only kick interactive login once per NeedsLogin episode when no AuthURL is available.
					n.startLogin(ctx, gen, lc)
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
	}

	var unwell string // What tailscaled finds wrong with itself.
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
		if len(st.Health) > 0 {
			unwell = strings.TrimSpace(st.Health[0])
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
	}
	n.changeStatus(func(st *StatusSnapshot) {
		if n.gen != gen {
			return
		}
		// The login may have changed while the status was asked for, so it is looked at only now.
		var problem string
		if n.signIn != nil && snap.waitsForPage() {
			problem = n.signIn.problem
		}
		if snap.State != "running" {
			snap.Error = cmp.Or(errMsg, problem, unwell)
		}
		*st = snap
	})
	return snap, true
}
