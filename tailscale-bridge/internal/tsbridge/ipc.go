package tsbridge

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net"
	"strings"
	"sync"
)

const (
	maxControlLineBytes = 256 * 1024
	maxConcurrentConns  = 128
)

// ControlRequest is one NDJSON line sent from the owner process over the private stdin pipe.
type ControlRequest struct {
	ID             uint64   `json:"id"`
	Op             string   `json:"op"`
	StateDir       string   `json:"state_dir,omitempty"`
	Hostname       string   `json:"hostname,omitempty"`
	ControlURL     string   `json:"control_url,omitempty"`
	AuthKey        string   `json:"auth_key,omitempty"`
	DialListen     string   `json:"dial_listen,omitempty"`
	DialToken      string   `json:"dial_token,omitempty"`
	IcebowPort     uint16   `json:"icebow_port,omitempty"`
	Port           uint16   `json:"port,omitempty"`
	ForwardAddr    string   `json:"forward_addr,omitempty"`
	ForwardToken   string   `json:"forward_token,omitempty"`
	AllowedTargets []string `json:"allowed_targets,omitempty"`
	DeniedPIDs     []int    `json:"denied_pids,omitempty"`
}

// ControlResponse is one NDJSON response line written to stdout.
type ControlResponse struct {
	ID       uint64          `json:"id,omitempty"`
	Event    string          `json:"event,omitempty"`
	OK       bool            `json:"ok,omitempty"`
	Error    string          `json:"error,omitempty"`
	DialAddr string          `json:"dial_addr,omitempty"`
	Status   *StatusSnapshot `json:"status,omitempty"`
	Peers    []PeerInfo      `json:"peers,omitempty"`
}

// Controller manages the private stdin/stdout control loop, restricted dial listener, and
// authenticated inbound forwarder for a Dialer/Node.
type Controller struct {
	node          *Node
	dialer        Dialer
	magicSuffixFn func() string
	outMu         sync.Mutex
	out           io.Writer
	mu            sync.Mutex
	dialLn        net.Listener
	dialUnix      string
	dialStop      chan struct{}
	dialToken     []byte
	icebowPort    uint16
	rawAllowed    []string
	allowed       map[string]struct{}
	deniedPID     map[int]struct{}
	tsLn          net.Listener
	tsStop        chan struct{}
	dialSem       chan struct{}
	inboundSem    chan struct{}
	shutdownOnce  sync.Once
	logf          func(string, ...any)
}

// NewController creates a Controller backed by a real tsnet Node.
func NewController(out io.Writer, logf func(string, ...any)) *Controller {
	if logf == nil {
		logf = log.Printf
	}
	c := newController(out, logf)
	c.node = NewNode(func(snap StatusSnapshot) {
		c.writeJSON(ControlResponse{Event: "status", Status: &snap})
	}, logf)
	c.dialer = c.node
	return c
}

func newController(out io.Writer, logf func(string, ...any)) *Controller {
	return &Controller{
		out:        out,
		icebowPort: DefaultIcebowPort,
		allowed:    make(map[string]struct{}),
		deniedPID:  make(map[int]struct{}),
		dialSem:    make(chan struct{}, maxConcurrentConns),
		inboundSem: make(chan struct{}, maxConcurrentConns),
		logf:       logf,
	}
}

// Run reads NDJSON control commands from in until EOF or error, then tears down all listeners and
// shuts down the embedded node.
func (c *Controller) Run(in io.Reader) {
	defer c.Shutdown()
	scanner := bufio.NewScanner(in)
	scanner.Buffer(make([]byte, 4096), maxControlLineBytes)
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" {
			continue
		}
		var req ControlRequest
		if err := json.Unmarshal([]byte(line), &req); err != nil {
			c.writeJSON(ControlResponse{OK: false, Error: fmt.Sprintf("invalid json: %v", err)})
			continue
		}
		resp := c.handle(req)
		c.writeJSON(resp)
	}
	if err := scanner.Err(); err != nil {
		c.logf("control loop exited with scanner error: %v", err)
	}
}

// Shutdown closes active listeners, removes the Unix dial socket, and stops the node.
// Serialized with sync.Once so concurrent signal handlers wait for shutdown to finish.
func (c *Controller) Shutdown() {
	c.shutdownOnce.Do(func() {
		c.stopInboundListener()
		c.stopDialListener()
		if c.node != nil {
			_ = c.node.Stop()
		}
	})
}

func (c *Controller) handle(req ControlRequest) ControlResponse {
	switch req.Op {
	case "start":
		return c.handleStart(req)
	case "listen":
		return c.handleListen(req)
	case "unlisten":
		c.stopInboundListener()
		return ControlResponse{ID: req.ID, OK: true}
	case "set_allowed_targets":
		c.setAllowedTargets(req.AllowedTargets)
		return ControlResponse{ID: req.ID, OK: true}
	case "set_denied_pids":
		c.setDeniedPIDs(req.DeniedPIDs)
		return ControlResponse{ID: req.ID, OK: true}
	case "status":
		if c.node == nil {
			return ControlResponse{ID: req.ID, OK: true, Status: &StatusSnapshot{State: "running"}}
		}
		st := c.node.Status()
		return ControlResponse{ID: req.ID, OK: true, Status: &st}
	case "peers":
		if c.node == nil {
			return ControlResponse{ID: req.ID, OK: true, Peers: []PeerInfo{}}
		}
		peers, err := c.node.Peers(context.Background())
		if err != nil {
			return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
		}
		return ControlResponse{ID: req.ID, OK: true, Peers: peers}
	case "logout":
		c.stopInboundListener()
		if c.node != nil {
			if err := c.node.Logout(context.Background()); err != nil {
				return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
			}
		}
		return ControlResponse{ID: req.ID, OK: true}
	case "stop":
		c.stopInboundListener()
		if c.node != nil {
			_ = c.node.Stop()
		}
		return ControlResponse{ID: req.ID, OK: true}
	case "network_change":
		if c.node != nil {
			c.node.NetworkChange(context.Background())
		}
		return ControlResponse{ID: req.ID, OK: true}
	default:
		return ControlResponse{ID: req.ID, OK: false, Error: fmt.Sprintf("unknown op %q", req.Op)}
	}
}

func (c *Controller) handleStart(req ControlRequest) ControlResponse {
	if req.DialToken == "" {
		return ControlResponse{ID: req.ID, OK: false, Error: "dial_token is required"}
	}
	c.stopInboundListener()

	port := req.IcebowPort
	if port == 0 {
		port = DefaultIcebowPort
	}
	c.mu.Lock()
	c.dialToken = []byte(req.DialToken)
	c.icebowPort = port
	c.mu.Unlock()

	var dialAddr string
	if req.DialListen != "" {
		addr, err := c.startDialListener(req.DialListen)
		if err != nil {
			return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
		}
		dialAddr = addr
	}

	if c.node != nil {
		if err := c.node.Start(Config{
			StateDir:   req.StateDir,
			Hostname:   req.Hostname,
			ControlURL: req.ControlURL,
			AuthKey:    req.AuthKey,
		}); err != nil {
			c.stopDialListener()
			return ControlResponse{ID: req.ID, OK: false, Error: err.Error()}
		}
	}
	return ControlResponse{ID: req.ID, OK: true, DialAddr: dialAddr}
}

func (c *Controller) writeJSON(resp ControlResponse) {
	raw, err := json.Marshal(resp)
	if err != nil {
		return
	}
	raw = append(raw, '\n')
	c.outMu.Lock()
	_, _ = c.out.Write(raw)
	c.outMu.Unlock()
}
