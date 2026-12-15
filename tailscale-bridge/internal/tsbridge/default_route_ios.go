//go:build ios && cgo

package tsbridge

/*
#cgo ios CFLAGS: -fblocks
#cgo ios LDFLAGS: -framework Network

extern void alton_tsnet_start_path_monitor(void);
*/
import "C"

import (
	"sync"

	"tailscale.com/net/netmon"
)

var (
	iosPathMu        sync.Mutex
	iosPathStarted   bool
	iosPathSeen      bool
	iosPathIfName    string
	iosPathSatisfied bool
	iosPathNextID    uint64
	iosPathListeners = make(map[uint64]func())
)

//export altonTsnetOnPathUpdate
func altonTsnetOnPathUpdate(cIfName *C.char, cSatisfied C.int) {
	ifName := ""
	if cIfName != nil {
		ifName = C.GoString(cIfName)
	}
	satisfied := cSatisfied != 0
	if ifName != "" {
		netmon.UpdateLastKnownDefaultRouteInterface(ifName)
	}

	iosPathMu.Lock()
	prevSeen := iosPathSeen
	prevIf := iosPathIfName
	prevSatisfied := iosPathSatisfied
	iosPathSeen = true
	if ifName != "" {
		iosPathIfName = ifName
	}
	iosPathSatisfied = satisfied

	shouldNotify := prevSeen && satisfied && (!prevSatisfied || (ifName != "" && ifName != prevIf))
	var listeners []func()
	if shouldNotify {
		listeners = make([]func(), 0, len(iosPathListeners))
		for _, fn := range iosPathListeners {
			listeners = append(listeners, fn)
		}
	}
	iosPathMu.Unlock()

	for _, fn := range listeners {
		go fn()
	}
}

func startDefaultRouteMonitor(onChange func()) func() {
	iosPathMu.Lock()
	iosPathNextID++
	id := iosPathNextID
	if onChange != nil {
		iosPathListeners[id] = onChange
	}
	needStart := !iosPathStarted
	iosPathStarted = true
	iosPathMu.Unlock()

	if needStart {
		C.alton_tsnet_start_path_monitor()
	}

	return func() {
		iosPathMu.Lock()
		delete(iosPathListeners, id)
		iosPathMu.Unlock()
	}
}
