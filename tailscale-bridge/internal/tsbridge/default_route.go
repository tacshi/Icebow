package tsbridge

type pathUpdateAction int

const (
	pathActionNone pathUpdateAction = iota
	// pathActionPoll asks netmon to re-check interface addresses/flags and default route
	// without tearing down healthy sockets unless the interface state actually changed
	// (e.g. initial default route discovery or 4G <-> 5G IP handoff on pdp_ip0).
	pathActionPoll
	// pathActionNetworkChange triggers a full netmon refresh + magicsock Rebind + ReSTUN
	// when connectivity recovers from offline or switches to a different network interface.
	pathActionNetworkChange
)

type pathMonitorState struct {
	seen      bool
	ifName    string
	satisfied bool
}

func (s *pathMonitorState) update(ifName string, satisfied bool) pathUpdateAction {
	prevSeen := s.seen
	prevIf := s.ifName
	prevSatisfied := s.satisfied
	s.seen = true
	s.satisfied = satisfied
	if ifName != "" {
		s.ifName = ifName
	}

	if !satisfied {
		return pathActionNone
	}
	if !prevSeen {
		if ifName != "" {
			return pathActionPoll
		}
		return pathActionNone
	}
	if !prevSatisfied {
		return pathActionNetworkChange
	}
	if ifName != "" && prevIf != "" && ifName != prevIf {
		return pathActionNetworkChange
	}
	return pathActionPoll
}
