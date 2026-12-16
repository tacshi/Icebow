package tsbridge

import (
	"slices"
	"strings"
	"time"
)

type pathUpdateAction int

const (
	pathActionNone pathUpdateAction = iota
	// pathActionPoll asks netmon to re-check interface addresses/flags and default route
	// without tearing down healthy sockets unless the interface state actually changed
	// (e.g. initial default route discovery or 4G <-> 5G IP handoff on pdp_ip0).
	pathActionPoll
	// pathActionNetworkChange triggers a full netmon refresh + magicsock Rebind + ReSTUN
	// when connectivity recovers from sustained offline or switches to a different network interface.
	pathActionNetworkChange
)

// briefOfflineThreshold is the maximum duration of a transient unsatisfied path blip
// (such as a 5G <-> 4G radio handoff or cell tower reselection) that should poll netmon
// instead of unconditionally forcing a destructive magicsock Rebind when the same interface returns.
const briefOfflineThreshold = 3 * time.Second

type pathMonitorState struct {
	seen         bool
	ifName       string
	prevIfaces   []string
	satisfied    bool
	offlineSince time.Time
}

func parsePathInterfaces(raw string) []string {
	if raw == "" {
		return nil
	}
	parts := strings.Split(raw, ",")
	out := make([]string, 0, len(parts))
	for _, part := range parts {
		name := strings.TrimSpace(part)
		if name == "" || slices.Contains(out, name) {
			continue
		}
		out = append(out, name)
	}
	return out
}

func ifaceFamily(name string) string {
	return strings.TrimRight(name, "0123456789")
}

func (s *pathMonitorState) update(ifName string, satisfied bool) pathUpdateAction {
	_, action := s.updateAt(parsePathInterfaces(ifName), satisfied, time.Now())
	return action
}

func (s *pathMonitorState) updateAt(ifaces []string, satisfied bool, now time.Time) (string, pathUpdateAction) {
	prevSeen := s.seen
	prevIf := s.ifName
	prevIfaces := s.prevIfaces
	prevSatisfied := s.satisfied
	s.seen = true
	s.satisfied = satisfied

	if !satisfied {
		if s.offlineSince.IsZero() {
			s.offlineSince = now
		}
		return "", pathActionNone
	}

	offlineDur := time.Duration(0)
	if !s.offlineSince.IsZero() {
		offlineDur = now.Sub(s.offlineSince)
		s.offlineSince = time.Time{}
	}

	chosen := prevIf
	if len(ifaces) > 0 {
		if prevIf != "" && slices.Contains(ifaces, prevIf) {
			primary := ifaces[0]
			// Switch away from an existing interface only when a newly appearing different-family
			// interface becomes primary (e.g. Wi-Fi en0 or VPN utun* joining ahead of pdp_ip0).
			// Ignore enumeration reorders of already-present interfaces and secondary same-family
			// interfaces (e.g. dual-PDP pdp_ip1 alongside pdp_ip0).
			if primary != prevIf &&
				ifaceFamily(primary) != ifaceFamily(prevIf) &&
				!slices.Contains(prevIfaces, primary) {
				chosen = primary
			} else {
				chosen = prevIf
			}
		} else {
			chosen = ifaces[0]
		}
		s.ifName = chosen
		s.prevIfaces = slices.Clone(ifaces)
	}

	if !prevSeen {
		if chosen != "" {
			return chosen, pathActionPoll
		}
		return "", pathActionNone
	}
	if !prevSatisfied {
		// Brief cellular radio blips that return on the exact same interface only poll netmon:
		// if interface IPs actually changed, netmon itself triggers a single major linkChange;
		// otherwise healthy DERP/UDP sockets stay intact.
		if prevIf != "" && chosen == prevIf && offlineDur < briefOfflineThreshold {
			return chosen, pathActionPoll
		}
		return chosen, pathActionNetworkChange
	}
	if chosen != "" && prevIf != "" && chosen != prevIf {
		return chosen, pathActionNetworkChange
	}
	return chosen, pathActionPoll
}
