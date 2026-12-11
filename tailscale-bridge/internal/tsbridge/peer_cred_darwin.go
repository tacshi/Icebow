//go:build darwin

package tsbridge

import (
	"net"
	"os"

	"golang.org/x/sys/unix"
)

func unixPeerCred(conn net.Conn) (uid int, pid int, ok bool) {
	uc, isUnix := conn.(*net.UnixConn)
	if !isUnix {
		return 0, 0, false
	}
	raw, err := uc.SyscallConn()
	if err != nil {
		return 0, 0, false
	}
	var cred *unix.Xucred
	var credErr error
	var pidVal int
	var pidErr error
	if err := raw.Control(func(fd uintptr) {
		cred, credErr = unix.GetsockoptXucred(int(fd), unix.SOL_LOCAL, unix.LOCAL_PEERCRED)
		pidVal, pidErr = unix.GetsockoptInt(int(fd), unix.SOL_LOCAL, unix.LOCAL_PEERPID)
	}); err != nil {
		return 0, 0, false
	}
	if credErr != nil || cred == nil {
		return 0, 0, false
	}
	if pidErr != nil {
		return int(cred.Uid), 0, true
	}
	return int(cred.Uid), pidVal, true
}

func currentUID() int {
	return os.Getuid()
}
