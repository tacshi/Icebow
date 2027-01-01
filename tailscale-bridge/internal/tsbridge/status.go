package tsbridge

import (
	"strings"

	"tailscale.com/ipn"
)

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

// waitsForPage says whether the node needs a sign-in, and has no page for it yet.
func (s StatusSnapshot) waitsForPage() bool {
	return s.State == "needs_login" && s.AuthURL == ""
}

// Status returns the latest observed StatusSnapshot.
func (n *Node) Status() StatusSnapshot {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.status
}

func (n *Node) isCurrentGen(gen uint64) bool {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.gen == gen
}

// changeStatus lets edit alter the status under n.mu, and tells onStatus if it did. Changes happen
// one at a time, callback included, so that callbacks arrive in the order Status() saw the changes.
// onStatus must not change the status itself.
func (n *Node) changeStatus(edit func(st *StatusSnapshot)) {
	n.changeMu.Lock()
	defer n.changeMu.Unlock()
	n.mu.Lock()
	next := n.status
	edit(&next)
	changed := !statusEqual(n.status, next)
	n.status = next
	n.mu.Unlock()
	if changed && n.onStatus != nil {
		n.onStatus(next)
	}
}

func (n *Node) setStatusForGen(gen uint64, next StatusSnapshot) {
	n.changeStatus(func(st *StatusSnapshot) {
		if n.gen == gen {
			*st = next
		}
	})
}

func (n *Node) setStatus(next StatusSnapshot) {
	n.changeStatus(func(st *StatusSnapshot) { *st = next })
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
