//go:build darwin

package tsbridge

import (
	"tailscale.com/net/netns"
	"tailscale.com/types/logger"
)

func init() {
	// Icebow's embedded tsnet.Server uses a pure userspace gVisor netstack with no kernel utun,
	// so it cannot cause a routing loop into itself. Disabling Darwin's IP_BOUND_IF / IPV6_BOUND_IF
	// socket pinning lets macOS and iOS route control-plane, DERP, and WireGuard sockets naturally
	// over the active network path (Wi-Fi, 5G/4G NAT64, or an active VPN/proxy tunnel like
	// Shadowrocket) instead of bypassing VPNs or blackholing onto a stale interface.
	netns.SetDisableBindConnToInterface(logger.Discard, true)
}
