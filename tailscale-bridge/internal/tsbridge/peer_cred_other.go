//go:build !darwin && !linux

package tsbridge

import "net"

func unixPeerCred(_ net.Conn) (uid int, pid int, ok bool) {
	return 0, 0, false
}

func currentUID() int {
	return -1
}
