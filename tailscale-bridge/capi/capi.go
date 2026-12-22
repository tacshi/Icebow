//go:build unix

package main

/*
#include <signal.h>
#include <stdlib.h>

typedef void (*icebow_tsnet_status_cb)(const char *status_json, void *ctx);

static void invoke_status_cb(icebow_tsnet_status_cb cb, const char *json, void *ctx) {
	if (cb != NULL) {
		cb(json, ctx);
	}
}

// Go goroutines execute on small 2-8 KiB stacks and require all non-Go signal
// handlers in the same process to set SA_ONSTACK so the kernel delivers signals
// onto Go's 32 KiB gsignal stack instead of overflowing a live goroutine stack.
static void ensure_sigchld_onstack(void) {
	struct sigaction sa;
	if (sigaction(SIGCHLD, NULL, &sa) != 0) {
		return;
	}
	void *fn = (sa.sa_flags & SA_SIGINFO) ? (void *)sa.sa_sigaction : (void *)sa.sa_handler;
	if (fn == (void *)SIG_DFL || fn == (void *)SIG_IGN) {
		return;
	}
	if ((sa.sa_flags & SA_ONSTACK) == 0) {
		sa.sa_flags |= SA_ONSTACK;
		(void)sigaction(SIGCHLD, &sa, NULL);
	}
}
*/
import "C"

import (
	"context"
	"encoding/json"
	"sync"
	"time"
	"unsafe"

	"github.com/icebow/tailscale-bridge/internal/tsbridge"
)

var (
	mu       sync.Mutex
	cbMu     sync.Mutex // Serializes status callback registration and delivery (never nested inside mu).
	node     *tsbridge.Node
	statusCB C.icebow_tsnet_status_cb
	statusCx unsafe.Pointer
)

func deliverStatus(snap tsbridge.StatusSnapshot) {
	raw, err := json.Marshal(snap)
	if err != nil {
		return
	}
	cbMu.Lock()
	defer cbMu.Unlock()
	if statusCB == nil {
		return
	}
	cs := C.CString(string(raw))
	C.invoke_status_cb(statusCB, cs, statusCx)
	C.free(unsafe.Pointer(cs))
}

func ensureNodeLocked() *tsbridge.Node {
	if node == nil {
		node = tsbridge.NewNode(deliverStatus, nil)
	}
	return node
}

func setErr(errOut **C.char, err error) C.int {
	if errOut != nil && err != nil {
		*errOut = C.CString(err.Error())
	}
	return -1
}

//export icebow_tsnet_set_status_callback
func icebow_tsnet_set_status_callback(cb C.icebow_tsnet_status_cb, ctx unsafe.Pointer) C.int {
	mu.Lock()
	n := ensureNodeLocked()
	snap := n.Status()
	mu.Unlock()

	cbMu.Lock()
	statusCB = cb
	statusCx = ctx
	if statusCB != nil {
		if raw, err := json.Marshal(snap); err == nil {
			cs := C.CString(string(raw))
			C.invoke_status_cb(statusCB, cs, statusCx)
			C.free(unsafe.Pointer(cs))
		}
	}
	cbMu.Unlock()
	return 0
}

//export icebow_tsnet_start
func icebow_tsnet_start(configJSON *C.char, errOut **C.char) C.int {
	C.ensure_sigchld_onstack()
	if configJSON == nil {
		return setErr(errOut, errMissingConfig)
	}
	var cfg tsbridge.Config
	if err := json.Unmarshal([]byte(C.GoString(configJSON)), &cfg); err != nil {
		return setErr(errOut, err)
	}
	mu.Lock()
	n := ensureNodeLocked()
	mu.Unlock()
	if err := n.Start(cfg); err != nil {
		return setErr(errOut, err)
	}
	return 0
}

//export icebow_tsnet_stop
func icebow_tsnet_stop() C.int {
	mu.Lock()
	n := node
	mu.Unlock()
	if n != nil {
		_ = n.Stop()
	}
	return 0
}

//export icebow_tsnet_logout
func icebow_tsnet_logout(errOut **C.char) C.int {
	mu.Lock()
	n := node
	mu.Unlock()
	if n == nil {
		return 0
	}
	if err := n.Logout(context.Background()); err != nil {
		return setErr(errOut, err)
	}
	return 0
}

//export icebow_tsnet_status_json
func icebow_tsnet_status_json() *C.char {
	mu.Lock()
	n := ensureNodeLocked()
	mu.Unlock()
	raw, err := json.Marshal(n.Status())
	if err != nil {
		return C.CString(`{"state":"error","error":"marshal failed"}`)
	}
	return C.CString(string(raw))
}

//export icebow_tsnet_dial_fd
func icebow_tsnet_dial_fd(addr *C.char, clientFD C.int, timeoutMs C.int, errOut **C.char) C.int {
	mu.Lock()
	n := node
	mu.Unlock()
	goAddr := ""
	if addr != nil {
		goAddr = C.GoString(addr)
	}
	timeout := time.Duration(timeoutMs) * time.Millisecond
	var dialer tsbridge.Dialer
	if n != nil {
		dialer = n
	}
	if err := tsbridge.DialOverFD(dialer, goAddr, int(clientFD), timeout); err != nil {
		return setErr(errOut, err)
	}
	return 0
}

//export icebow_tsnet_network_change
func icebow_tsnet_network_change() C.int {
	C.ensure_sigchld_onstack()
	mu.Lock()
	n := node
	mu.Unlock()
	if n != nil {
		n.NetworkChange(context.Background())
	}
	return 0
}

//export icebow_tsnet_free_string
func icebow_tsnet_free_string(s *C.char) {
	if s != nil {
		C.free(unsafe.Pointer(s))
	}
}

type staticErr string

func (e staticErr) Error() string { return string(e) }

const errMissingConfig = staticErr("config_json is required")

func main() {}
