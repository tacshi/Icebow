package tsbridge

import (
	"context"
	"fmt"
	"time"
)

const (
	loginTimeout       = 10 * time.Second
	loginRetryMinDelay = time.Second
	loginRetryMaxDelay = 30 * time.Second
)

// login is one request for a sign-in page. Node.mu guards it.
type login struct {
	cancel  context.CancelFunc
	problem string // Why the page could not be asked for yet, or "".
}

// stop has nobody ask for the page any more, nor hear why that failed.
func (l *login) stop() {
	l.cancel()
	l.problem = ""
}

// startLogin asks for a sign-in page in the background, unless that was done since the last endLogin.
// It tries until tailscaled takes the request, as tailscaled says nothing more on its bus while it
// waits for a login that never began, and nobody would ask again.
func (n *Node) startLogin(ctx context.Context, gen uint64, lc ipnClient) {
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.signIn != nil {
		return
	}
	ctx, cancel := context.WithCancel(ctx)
	l := &login{cancel: cancel}
	n.signIn = l
	n.bgWG.Go(func() {
		defer cancel()
		for delay := loginRetryMinDelay; ; delay = min(2*delay, loginRetryMaxDelay) {
			attempt, done := context.WithTimeout(ctx, loginTimeout)
			err := lc.StartLoginInteractive(attempt)
			done()
			if err == nil {
				n.showLoginProblem(ctx, gen, l, "")
				return
			}
			if ctx.Err() != nil {
				return
			}
			problem := fmt.Sprintf("could not start the sign-in: %v", err)
			n.logf("%s", problem)
			n.showLoginProblem(ctx, gen, l, problem)
			select {
			case <-ctx.Done():
				return
			case <-time.After(delay):
			}
		}
	})
}

// stopLogin leaves it at the login there was: there is a page now.
func (n *Node) stopLogin() {
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.signIn != nil {
		n.signIn.stop()
	}
}

// endLogin stops the login, and has the next startLogin ask anew.
func (n *Node) endLogin() {
	n.stopLogin()
	n.mu.Lock()
	defer n.mu.Unlock()
	n.signIn = nil
}

// showLoginProblem puts problem in the status in place of the one before, while the node still waits
// for the page that l, which ends with ctx, asks for.
func (n *Node) showLoginProblem(ctx context.Context, gen uint64, l *login, problem string) {
	n.changeStatus(func(st *StatusSnapshot) {
		if ctx.Err() != nil {
			return
		}
		before := l.problem
		l.problem = problem
		if n.gen == gen && st.waitsForPage() && (problem != "" || st.Error == before) {
			st.Error = problem
		}
	})
}
