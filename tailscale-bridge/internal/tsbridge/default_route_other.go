//go:build !(ios && cgo)

package tsbridge

func primeDefaultRouteMonitor() {}

func startDefaultRouteMonitor(func(), func()) func() {
	return func() {}
}
