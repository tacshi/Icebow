//go:build unix

package tsbridge

import (
	"bytes"
	"io"
	"net"
	"os"
	"syscall"
	"testing"
	"time"
)

func TestDialOverFDBridgesAndClosesOriginalFD(t *testing.T) {
	echoLn, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer echoLn.Close()
	go func() {
		for {
			c, err := echoLn.Accept()
			if err != nil {
				return
			}
			go func(conn net.Conn) {
				defer conn.Close()
				_, _ = io.Copy(conn, conn)
			}(c)
		}
	}()

	mock := &mockDialer{dialTarget: echoLn.Addr().String()}

	// Reject non-tailnet host and close the passed FD.
	badFDs, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer syscall.Close(badFDs[0])
	if err := DialOverFD(mock, "192.168.1.5:44330", badFDs[1], 2*time.Second); err == nil {
		t.Fatal("expected non-tailnet target to fail")
	}

	// Valid tailnet host bridges over socketpair cleanly.
	fds, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
	if err != nil {
		t.Fatal(err)
	}
	if err := DialOverFD(mock, "100.88.1.2:44330", fds[1], 5*time.Second); err != nil {
		_ = syscall.Close(fds[0])
		t.Fatalf("DialOverFD failed: %v", err)
	}

	clientFile := os.NewFile(uintptr(fds[0]), "client")
	clientConn, err := net.FileConn(clientFile)
	_ = clientFile.Close()
	if err != nil {
		t.Fatal(err)
	}
	defer clientConn.Close()

	payload := []byte("hello-from-mobile-socketpair")
	if _, err := clientConn.Write(payload); err != nil {
		t.Fatal(err)
	}
	reply := make([]byte, len(payload))
	_ = clientConn.SetReadDeadline(time.Now().Add(3 * time.Second))
	if _, err := io.ReadFull(clientConn, reply); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(reply, payload) {
		t.Fatalf("unexpected echo payload: got %q, want %q", reply, payload)
	}
}
