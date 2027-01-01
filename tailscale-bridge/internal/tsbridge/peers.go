package tsbridge

import (
	"context"
	"errors"
	"fmt"
	"net/netip"
	"strings"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn/ipnstate"
)

// PeerInfo summarizes another node visible on the embedded tailnet.
type PeerInfo struct {
	Hostname string   `json:"hostname"`
	DNSName  string   `json:"dns_name,omitempty"`
	IPs      []string `json:"ips,omitempty"`
	OS       string   `json:"os,omitempty"`
	Online   bool     `json:"online"`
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
