//go:build android && cgo

package tsbridge

/*
#include <ifaddrs.h>
#include <net/if.h>
#include <netinet/in.h>
*/
import "C"

import (
	"fmt"
	"net"
	"syscall"
	"unsafe"

	"tailscale.com/net/netmon"
)

// Android 11+ denies apps the netlink requests behind Go's net.Interfaces, so tsnet fails to start
// with "netlinkrib: permission denied". Bionic's getifaddrs stays within what apps may ask for.
func init() {
	netmon.RegisterInterfaceGetter(androidInterfaces)
}

func androidInterfaces() ([]netmon.Interface, error) {
	var head *C.struct_ifaddrs
	if rc, err := C.getifaddrs(&head); rc != 0 {
		return nil, fmt.Errorf("getifaddrs: %w", err)
	}
	defer C.freeifaddrs(head)

	var out []netmon.Interface
	byName := make(map[string]int)
	for entry := head; entry != nil; entry = entry.ifa_next {
		name := C.GoString(entry.ifa_name)
		i, seen := byName[name]
		if !seen {
			i = len(out)
			byName[name] = i
			out = append(out, netmon.Interface{
				Interface: &net.Interface{
					Index: int(C.if_nametoindex(entry.ifa_name)),
					Name:  name,
					Flags: interfaceFlags(uint32(entry.ifa_flags)),
				},
				// Non-nil even when empty, so Addrs never falls back to netlink.
				AltAddrs: []net.Addr{},
			})
		}
		ip := sockaddrIP(entry.ifa_addr)
		mask := sockaddrIP(entry.ifa_netmask)
		if ip != nil && len(mask) == len(ip) {
			out[i].AltAddrs = append(out[i].AltAddrs, &net.IPNet{IP: ip, Mask: net.IPMask(mask)})
		}
	}
	return out, nil
}

func interfaceFlags(raw uint32) net.Flags {
	var flags net.Flags
	for bit, flag := range map[uint32]net.Flags{
		syscall.IFF_UP:          net.FlagUp,
		syscall.IFF_BROADCAST:   net.FlagBroadcast,
		syscall.IFF_LOOPBACK:    net.FlagLoopback,
		syscall.IFF_POINTOPOINT: net.FlagPointToPoint,
		syscall.IFF_MULTICAST:   net.FlagMulticast,
		syscall.IFF_RUNNING:     net.FlagRunning,
	} {
		if raw&bit != 0 {
			flags |= flag
		}
	}
	return flags
}

// sockaddrIP returns the address in an IPv4 or IPv6 sockaddr, or nil for any other family.
func sockaddrIP(sa *C.struct_sockaddr) net.IP {
	if sa == nil {
		return nil
	}
	switch sa.sa_family {
	case C.AF_INET:
		addr := &(*C.struct_sockaddr_in)(unsafe.Pointer(sa)).sin_addr
		return C.GoBytes(unsafe.Pointer(addr), net.IPv4len)
	case C.AF_INET6:
		addr := &(*C.struct_sockaddr_in6)(unsafe.Pointer(sa)).sin6_addr
		return C.GoBytes(unsafe.Pointer(addr), net.IPv6len)
	}
	return nil
}
