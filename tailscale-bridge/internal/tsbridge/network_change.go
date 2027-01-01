package tsbridge

import (
	"context"
	"net"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/net/netmon"
)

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
