package tsbridge

import (
	"errors"
	"io"
	"net"
	"sync"
	"sync/atomic"
	"time"
)

const halfCloseDrainLimit = 5 * time.Second

// acceptLoop serves each connection of ln on its own goroutine, as many at once as slots has room
// for, until stop closes.
func acceptLoop(ln net.Listener, slots chan struct{}, stop <-chan struct{}, serve func(net.Conn)) {
	for {
		conn, err := ln.Accept()
		if err != nil {
			select {
			case <-stop:
				return
			default:
			}
			if errors.Is(err, net.ErrClosed) {
				return
			}
			time.Sleep(50 * time.Millisecond)
			continue
		}
		select {
		case slots <- struct{}{}:
		case <-stop:
			_ = conn.Close()
			return
		}
		go func() {
			defer func() { <-slots }()
			serve(conn)
		}()
	}
}

type halfCloseIdleReader struct {
	conn        net.Conn
	idleTimeout time.Duration
	draining    atomic.Bool
}

func (r *halfCloseIdleReader) startDrain() {
	r.draining.Store(true)
	_ = r.conn.SetReadDeadline(time.Now().Add(r.idleTimeout))
}

func (r *halfCloseIdleReader) Read(p []byte) (int, error) {
	if r.draining.Load() {
		_ = r.conn.SetReadDeadline(time.Now().Add(r.idleTimeout))
	}
	n, err := r.conn.Read(p)
	if n > 0 && r.draining.Load() {
		_ = r.conn.SetReadDeadline(time.Now().Add(r.idleTimeout))
	}
	return n, err
}

func pipeBidirectional(a, b net.Conn) {
	pipeBidirectionalWithIdleTimeout(a, b, halfCloseDrainLimit)
}

func pipeBidirectionalWithIdleTimeout(a, b net.Conn, idleTimeout time.Duration) {
	ra := &halfCloseIdleReader{conn: a, idleTimeout: idleTimeout}
	rb := &halfCloseIdleReader{conn: b, idleTimeout: idleTimeout}
	var wg sync.WaitGroup
	wg.Add(2)
	copyOne := func(dst net.Conn, src *halfCloseIdleReader, peerReader *halfCloseIdleReader) {
		defer wg.Done()
		_, err := io.Copy(dst, src)
		if err != nil {
			_ = dst.Close()
			_ = src.conn.Close()
			return
		}
		if cw, ok := dst.(interface{ CloseWrite() error }); ok {
			if cwErr := cw.CloseWrite(); cwErr != nil {
				_ = dst.Close()
				_ = src.conn.Close()
				return
			}
			// Bound how long the opposite direction can stay idle after half-close on a blackholed
			// peer, while refreshing the deadline on each chunk of an active response.
			peerReader.startDrain()
		} else {
			_ = dst.Close()
			_ = src.conn.Close()
		}
	}
	go copyOne(b, ra, rb)
	go copyOne(a, rb, ra)
	wg.Wait()
}
