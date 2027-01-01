//go:build !wasip1

package calls

import (
	"net/http"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Developing answers as [Local] does, keeps WebSockets as a node does, and has done what the calls send.
func Developing(handler http.Handler) http.Handler {
	n := &node{outside: Outside{HTTP: http.DefaultTransport}}
	n.app = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		Local(handler).ServeHTTP(w, r)
		n.sendOff()
	})
	return n
}

// node does for one app what a node of a space does.
type node struct {
	app     http.Handler
	outside Outside
	sockets listening
}

func (n *node) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if isUpgrade(r) {
		n.open(w, r)
		return
	}
	n.app.ServeHTTP(w, r)
}

// sendOff has done what calls sent, apart from the call that is answered.
func (n *node) sendOff() {
	for _, errand := range take(func(host.Errand) bool { return true }) {
		switch e := errand.(type) {
		case host.Published:
			n.sockets.publish(e)
		case host.Timer:
			wait := time.Until(time.UnixMilli(int64(e.At)))
			time.AfterFunc(wait, func() { n.do(e) })
		default:
			go n.do(e)
		}
	}
}

func (n *node) do(errand host.Errand) {
	n.outside.Do(errand)
	n.sendOff()
}
