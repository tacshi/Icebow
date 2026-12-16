//go:build unix

package tsbridge

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"syscall"
	"time"
)

// DialOverFD validates that addr is a tailnet host:port, dials it via dialer, and bridges the
// resulting connection bidirectionally onto the provided Unix socketpair file descriptor.
//
// Ownership of fd is always consumed: on error fd is closed before returning; on success
// net.FileConn dups fd and the temporary *os.File is closed immediately to avoid leaking descriptors.
func DialOverFD(dialer Dialer, addr string, fd int, timeout time.Duration) error {
	if fd < 0 {
		return errors.New("invalid file descriptor")
	}
	if dialer == nil {
		_ = syscall.Close(fd)
		return errors.New("tsnet node is not started")
	}
	extraSuffix := ""
	if n, ok := dialer.(*Node); ok && n != nil {
		extraSuffix = n.MagicDNSSuffix()
	}
	canonicalAddr, _, _, err := CanonicalizeTailnetTarget(addr, extraSuffix)
	if err != nil {
		_ = syscall.Close(fd)
		return err
	}
	if timeout <= 0 {
		timeout = dialConnectTimeout
	}

	ctx, cancel := context.WithTimeout(context.Background(), timeout)
	remote, err := dialer.Dial(ctx, canonicalAddr)
	cancel()
	if err != nil {
		_ = syscall.Close(fd)
		return err
	}

	f := os.NewFile(uintptr(fd), "icebow-tsnet-pair")
	if f == nil {
		_ = remote.Close()
		_ = syscall.Close(fd)
		return errors.New("failed to adopt socketpair fd")
	}
	localConn, err := net.FileConn(f)
	// Always close the temporary *os.File right after net.FileConn (which dups the underlying FD).
	_ = f.Close()
	if err != nil {
		_ = remote.Close()
		return fmt.Errorf("adopt socketpair conn: %w", err)
	}

	go func() {
		defer localConn.Close()
		defer remote.Close()
		pipeBidirectional(localConn, remote)
	}()
	return nil
}
