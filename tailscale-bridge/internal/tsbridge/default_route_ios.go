//go:build ios && cgo

package tsbridge

/*
#cgo ios CFLAGS: -fblocks
#cgo ios LDFLAGS: -framework Network

extern void icebow_tsnet_start_path_monitor(void);
*/
import "C"

import (
	"net"
	"sync"
	"time"

	"tailscale.com/net/netmon"
)

type iosPathListener struct {
	onMajorChange func()
	onPoll        func()
}

const primeDefaultRouteWaitBudget = 250 * time.Millisecond

var (
	iosPathStartOnce  sync.Once
	iosPathFirstOnce  sync.Once
	iosPathFirstReady = make(chan struct{})
	iosPathMu         sync.Mutex
	iosPathState      pathMonitorState
	iosPathNextID     uint64
	iosPathListeners  = make(map[uint64]iosPathListener)
)

func interfaceHasUsableIP(name string) bool {
	ifc, err := net.InterfaceByName(name)
	if err != nil || ifc == nil || ifc.Flags&net.FlagUp == 0 {
		return false
	}
	addrs, err := ifc.Addrs()
	if err != nil {
		return false
	}
	return hasUsableInterfaceAddr(addrs)
}

//export icebowTsnetOnPathUpdate
func icebowTsnetOnPathUpdate(cIfNames *C.char, cSatisfied C.int) {
	rawIfaces := ""
	if cIfNames != nil {
		rawIfaces = C.GoString(cIfNames)
	}
	ifaces := filterUsablePathInterfaces(parsePathInterfaces(rawIfaces), interfaceHasUsableIP)
	satisfied := cSatisfied != 0

	iosPathMu.Lock()
	chosen, action := iosPathState.updateAt(ifaces, satisfied, time.Now())
	var callbacks []func()
	if action != pathActionNone {
		callbacks = make([]func(), 0, len(iosPathListeners))
		for _, listener := range iosPathListeners {
			switch action {
			case pathActionNetworkChange:
				if listener.onMajorChange != nil {
					callbacks = append(callbacks, listener.onMajorChange)
				}
			case pathActionPoll:
				if listener.onPoll != nil {
					callbacks = append(callbacks, listener.onPoll)
				}
			}
		}
	}
	iosPathMu.Unlock()

	if chosen != "" {
		netmon.UpdateLastKnownDefaultRouteInterface(chosen)
	}
	iosPathFirstOnce.Do(func() {
		close(iosPathFirstReady)
	})

	for _, fn := range callbacks {
		go fn()
	}
}

func primeDefaultRouteMonitor() {
	iosPathStartOnce.Do(func() {
		C.icebow_tsnet_start_path_monitor()
	})
	t := time.NewTimer(primeDefaultRouteWaitBudget)
	defer t.Stop()
	select {
	case <-iosPathFirstReady:
	case <-t.C:
	}
}

func startDefaultRouteMonitor(onMajorChange func(), onPoll func()) func() {
	primeDefaultRouteMonitor()

	iosPathMu.Lock()
	iosPathNextID++
	id := iosPathNextID
	iosPathListeners[id] = iosPathListener{
		onMajorChange: onMajorChange,
		onPoll:        onPoll,
	}
	alreadyHaveRoute := iosPathState.seen && iosPathState.satisfied && iosPathState.ifName != ""
	iosPathMu.Unlock()

	if alreadyHaveRoute && onPoll != nil {
		go onPoll()
	}

	return func() {
		iosPathMu.Lock()
		delete(iosPathListeners, id)
		iosPathMu.Unlock()
	}
}
