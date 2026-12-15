//go:build !(ios && cgo)

package tsbridge

func startDefaultRouteMonitor(func()) func() {
	return func() {}
}
