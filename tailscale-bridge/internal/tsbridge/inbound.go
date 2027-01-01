package tsbridge

import (
	"encoding/json"
	"net"
	"strings"
	"time"
)

const forwardDialTimeout = 5 * time.Second

type forwardHeader struct {
	Token      string `json:"token"`
	RemoteAddr string `json:"remote_addr"`
}

func (c *Controller) handleListen(req ControlRequest) ControlResponse {
	if req.ForwardAddr == "" || req.ForwardToken == "" {
		return ControlResponse{ID: req.ID, OK: false, Error: "forward_addr and forward_token are required"}
	}
	port := req.Port
	if port == 0 {
		port = DefaultIcebowPort
	}
	c.stopInboundListener()

	ln, err := c.dialer.Listen(port)
	if err != nil {
		return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
	}
	stop := make(chan struct{})
	c.mu.Lock()
	c.tsLn = ln
	c.tsStop = stop
	c.mu.Unlock()

	go acceptLoop(ln, c.inboundSem, stop, func(conn net.Conn) {
		forwardInboundConn(conn, req.ForwardAddr, req.ForwardToken)
	})
	return ControlResponse{ID: req.ID, OK: true}
}

func (c *Controller) stopInboundListener() {
	c.mu.Lock()
	ln := c.tsLn
	stop := c.tsStop
	c.tsLn = nil
	c.tsStop = nil
	c.mu.Unlock()
	if stop != nil {
		close(stop)
	}
	if ln != nil {
		_ = ln.Close()
	}
}

func forwardInboundConn(remoteConn net.Conn, forwardAddr, forwardToken string) {
	defer remoteConn.Close()
	remoteAddr := ""
	if ra := remoteConn.RemoteAddr(); ra != nil {
		remoteAddr = ra.String()
	}
	localConn, err := dialLocalEndpoint(forwardAddr, forwardDialTimeout)
	if err != nil {
		return
	}
	defer localConn.Close()

	hdr := forwardHeader{
		Token:      forwardToken,
		RemoteAddr: remoteAddr,
	}
	raw, err := json.Marshal(hdr)
	if err != nil {
		return
	}
	raw = append(raw, '\n')
	_ = localConn.SetWriteDeadline(time.Now().Add(dialHeaderTimeout))
	if _, err := localConn.Write(raw); err != nil {
		return
	}
	_ = localConn.SetWriteDeadline(time.Time{})

	pipeBidirectional(remoteConn, localConn)
}

func dialLocalEndpoint(spec string, timeout time.Duration) (net.Conn, error) {
	if path, ok := strings.CutPrefix(spec, "unix:"); ok {
		return net.DialTimeout("unix", path, timeout)
	}
	if addr, ok := strings.CutPrefix(spec, "tcp:"); ok {
		return net.DialTimeout("tcp", addr, timeout)
	}
	return net.DialTimeout("tcp", spec, timeout)
}
