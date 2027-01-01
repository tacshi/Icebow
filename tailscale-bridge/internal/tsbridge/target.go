package tsbridge

import (
	"errors"
	"fmt"
	"net"
	"net/netip"
	"strconv"
	"strings"
)

func isTailnetIP(ip netip.Addr) bool {
	if !ip.IsValid() || ip.Zone() != "" {
		return false
	}
	ip = ip.Unmap()
	if ip.Is4() {
		b := ip.As4()
		return b[0] == 100 && b[1] >= 64 && b[1] <= 127
	}
	if ip.Is6() {
		b := ip.As16()
		return b[0] == 0xfd && b[1] == 0x7a && b[2] == 0x11 && b[3] == 0x5c && b[4] == 0xa1 && b[5] == 0xe0
	}
	return false
}

// CanonicalizeTailnetTarget validates and normalizes a tailnet host:port into its canonical form
// (unmapped IPv4/IPv6 with no zone, or lowercased DNS name matching ".ts.net" or extraSuffix).
func CanonicalizeTailnetTarget(addr string, extraSuffix string) (canonical string, host string, port uint16, err error) {
	addr = strings.TrimSpace(addr)
	if addr == "" {
		return "", "", 0, errors.New("empty dial target")
	}
	rawHost, portStr, err := net.SplitHostPort(addr)
	if err != nil {
		return "", "", 0, fmt.Errorf("invalid target host:port: %w", err)
	}
	portVal, err := strconv.ParseUint(portStr, 10, 16)
	if err != nil || portVal == 0 {
		return "", "", 0, errors.New("invalid target port")
	}
	port = uint16(portVal)
	trimmed := strings.TrimSuffix(strings.TrimSpace(rawHost), ".")
	if ip, parseErr := netip.ParseAddr(trimmed); parseErr == nil {
		if ip.Zone() != "" {
			return "", "", 0, fmt.Errorf("zoned target IP %q is not permitted", trimmed)
		}
		ip = ip.Unmap()
		if !isTailnetIP(ip) {
			return "", "", 0, fmt.Errorf("target host %q is not a tailnet address", trimmed)
		}
		host = ip.String()
		return net.JoinHostPort(host, strconv.Itoa(int(port))), host, port, nil
	}

	lower := strings.ToLower(trimmed)
	if !isTailnetDNSName(lower, extraSuffix) {
		return "", "", 0, fmt.Errorf("target host %q is not a tailnet address", trimmed)
	}
	return net.JoinHostPort(lower, strconv.Itoa(int(port))), lower, port, nil
}

// validateDialTarget enforces the tailnet SSRF guard: the shared dial socket may only connect to
// tailnet IPv4 (100.64.0.0/10), tailnet IPv6 (fd7a:115c:a1e0::/48), or valid MagicDNS targets on
// Icebow's virtual port (default 44330), or an explicitly allowlisted canonical host:port.
func validateDialTarget(addr string, icebowPort uint16, allowed map[string]struct{}, extraSuffix string) (string, error) {
	canonical, _, port, err := CanonicalizeTailnetTarget(addr, extraSuffix)
	if err != nil {
		return "", err
	}
	if icebowPort == 0 {
		icebowPort = DefaultIcebowPort
	}
	if port == icebowPort {
		return canonical, nil
	}
	if _, ok := allowed[canonical]; ok {
		return canonical, nil
	}
	return "", fmt.Errorf("target port %d is not permitted on tailnet dial socket", port)
}

func isTailnetDNSName(lower string, extraSuffix string) bool {
	if len(lower) == 0 || len(lower) > 253 {
		return false
	}
	if strings.HasPrefix(lower, ".") || strings.HasPrefix(lower, "-") || strings.HasSuffix(lower, "-") || strings.Contains(lower, "..") {
		return false
	}
	for i := 0; i < len(lower); i++ {
		c := lower[i]
		if !((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-' || c == '.') {
			return false
		}
	}
	if strings.HasSuffix(lower, ".ts.net") {
		return true
	}
	extra := strings.ToLower(strings.Trim(strings.TrimSpace(extraSuffix), "."))
	return extra != "" && strings.HasSuffix(lower, "."+extra)
}
