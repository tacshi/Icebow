package tsbridge

import (
	"net"
	"net/netip"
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
	ifIPs        string
	expensive    bool
	satisfied    bool
	offlineSince time.Time
}

// isIgnoredPathInterface reports whether a Darwin/iOS interface name is a local, peer-to-peer,
// or non-internet interface (e.g. AirDrop awdl0, llw0, VoWiFi ipsec0) that must never be
// selected as the active Tailscale default route.
func isIgnoredPathInterface(name string) bool {
	lower := strings.ToLower(name)
	for _, prefix := range []string{
		"lo", "awdl", "llw", "anpi", "ap", "bridge", "ipsec", "stf", "gif", "xhc", "pktap",
	} {
		if strings.HasPrefix(lower, prefix) {
			return true
		}
	}
	return false
}

func isTunnelInterface(name string) bool {
	fam := strings.ToLower(ifaceFamily(name))
	switch fam {
	case "utun", "tun", "wg", "tailscale":
		return true
	default:
		return false
	}
}

func isCellularInterface(name string) bool {
	return strings.HasPrefix(strings.ToLower(name), "pdp_ip")
}

func parsePathInterfaces(raw string) []string {
	if raw == "" {
		return nil
	}
	parts := strings.Split(raw, ",")
	out := make([]string, 0, len(parts))
	for _, part := range parts {
		name := strings.TrimSpace(part)
		if name == "" || isIgnoredPathInterface(name) || slices.Contains(out, name) {
			continue
		}
		out = append(out, name)
	}
	return out
}

// routableInterfaceAddrSignature builds a canonical signature of routable non-loopback,
// non-link-local addresses on an interface (IPv4 addresses verbatim; IPv6 normalized to /64
// prefix so temporary privacy-address suffix rotations do not look like a new router).
func routableInterfaceAddrSignature(addrs []net.Addr) string {
	tokens := make([]string, 0, len(addrs))
	for _, a := range addrs {
		var stdIP net.IP
		switch v := a.(type) {
		case *net.IPNet:
			stdIP = v.IP
		case *net.IPAddr:
			stdIP = v.IP
		default:
			continue
		}
		ip, ok := netip.AddrFromSlice(stdIP)
		if !ok {
			continue
		}
		ip = ip.Unmap()
		if !ip.IsValid() || ip.IsLoopback() || ip.IsLinkLocalUnicast() || ip.IsLinkLocalMulticast() || ip.IsMulticast() || ip.IsUnspecified() {
			continue
		}
		if ip.Is6() {
			tokens = append(tokens, netip.PrefixFrom(ip, 64).Masked().String())
		} else {
			tokens = append(tokens, ip.String())
		}
	}
	if len(tokens) == 0 {
		return ""
	}
	slices.Sort(tokens)
	tokens = slices.Compact(tokens)
	return strings.Join(tokens, ",")
}

// hasUsableInterfaceAddr reports whether addrs includes at least one routable non-loopback,
// non-link-local IPv4 or IPv6 address (excluding link-local-only fe80:: interfaces such as an
// unassociated iOS Wi-Fi en0 while Wi-Fi is switched on).
func hasUsableInterfaceAddr(addrs []net.Addr) bool {
	return routableInterfaceAddrSignature(addrs) != ""
}

// filterUsablePathInterfaces prefers interfaces that currently have a usable routable IP,
// falling back to the full candidate list if none report one yet (e.g. during initial DHCP/PDP setup).
func filterUsablePathInterfaces(ifaces []string, hasUsableIP func(string) bool) []string {
	if len(ifaces) == 0 || hasUsableIP == nil {
		return ifaces
	}
	usable := make([]string, 0, len(ifaces))
	for _, name := range ifaces {
		if hasUsableIP(name) {
			usable = append(usable, name)
		}
	}
	if len(usable) > 0 {
		return usable
	}
	return ifaces
}

func ifaceFamily(name string) string {
	return strings.TrimRight(name, "0123456789")
}

func (s *pathMonitorState) update(ifName string, satisfied bool) pathUpdateAction {
	_, action := s.updateAt(parsePathInterfaces(ifName), satisfied, time.Now())
	return action
}

func (s *pathMonitorState) updateAt(ifaces []string, satisfied bool, now time.Time) (string, pathUpdateAction) {
	return s.updateSnapshotAt(ifaces, satisfied, s.expensive, nil, now)
}

func (s *pathMonitorState) updateSnapshotAt(
	ifaces []string,
	satisfied bool,
	expensive bool,
	chosenIPs func(string) string,
	now time.Time,
) (string, pathUpdateAction) {
	prevSeen := s.seen
	prevIf := s.ifName
	prevIPs := s.ifIPs
	prevExpensive := s.expensive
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
			// Keep the existing interface across same-family churn (e.g. dual-PDP pdp_ip1
			// alongside pdp_ip0) or while a VPN tunnel (utun*) stays active alongside its
			// underlay. When iOS switches the preferred physical family (e.g. Wi-Fi Assist
			// promoting pdp_ip0 ahead of failing en0, or returning home from pdp_ip0 to en0),
			// switch immediately to primary so Tailscale rebinds onto the active route.
			if primary != prevIf &&
				ifaceFamily(primary) != ifaceFamily(prevIf) &&
				!isTunnelInterface(prevIf) {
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

	curIPs := ""
	if chosen != "" && chosenIPs != nil {
		curIPs = chosenIPs(chosen)
	}
	if curIPs != "" {
		s.ifIPs = curIPs
	} else if chosen != prevIf {
		s.ifIPs = ""
	}
	s.expensive = expensive

	if !prevSeen {
		if chosen != "" {
			return chosen, pathActionPoll
		}
		return "", pathActionNone
	}

	// Non-cellular IP change (e.g. en0 moving from home Wi-Fi 192.168.1.x to iPhone Personal
	// Hotspot 172.20.10.x or another SSID) or an expensive-flag flip (Home Wi-Fi <-> Personal
	// Hotspot) always means a distinct upstream network that invalidates existing sockets.
	ipChanged := chosen != "" && prevIf == chosen && !isCellularInterface(chosen) &&
		prevIPs != "" && curIPs != "" && curIPs != prevIPs
	expensiveChanged := prevExpensive != expensive

	if !prevSatisfied {
		// Brief cellular radio blips that return on the exact same cellular interface only poll
		// netmon: if interface IPs actually changed, netmon itself triggers a single major
		// linkChange; otherwise healthy DERP/UDP sockets stay intact. Non-cellular interfaces
		// (like Wi-Fi en0) returning from unsatisfied indicate reassociation/SSID/hotspot change.
		if prevIf != "" && chosen == prevIf && isCellularInterface(chosen) &&
			offlineDur < briefOfflineThreshold && !expensiveChanged {
			return chosen, pathActionPoll
		}
		return chosen, pathActionNetworkChange
	}
	if chosen != "" && prevIf != "" && chosen != prevIf {
		return chosen, pathActionNetworkChange
	}
	if expensiveChanged || ipChanged {
		return chosen, pathActionNetworkChange
	}
	return chosen, pathActionPoll
}
