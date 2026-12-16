package main

import (
	"log"
	"os"
	"os/signal"
	"syscall"

	"github.com/icebow/tailscale-bridge/internal/tsbridge"
)

func main() {
	log.SetOutput(os.Stderr)
	log.SetPrefix("[icebow-tsnet] ")

	ctrl := tsbridge.NewController(os.Stdout, log.Printf)

	sigCh := make(chan os.Signal, 2)
	signal.Notify(sigCh, os.Interrupt, syscall.SIGTERM)
	go func() {
		<-sigCh
		ctrl.Shutdown()
		os.Exit(0)
	}()

	ctrl.Run(os.Stdin)
}
