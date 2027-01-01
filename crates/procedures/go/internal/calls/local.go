//go:build !wasip1

package calls

import (
	"context"
	"net/http"
	"sync"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/pages"
)

// one is held by the call under way: there is one database, and calls run one after another.
var one sync.Mutex

// turn runs a call, which says whether its writes apply.
func turn(access host.Access, caller host.Caller, run func() outcome) {
	one.Lock()
	defer one.Unlock()
	host.Here.Begin(access, caller)
	if run() == failed {
		host.Here.Undo()
	} else {
		host.Here.End()
	}
	// The pages that it wrote may not be there.
	pages.Forget()
}

// Empty leaves nothing in the database.
func Empty() {
	one.Lock()
	defer one.Unlock()
	*host.Here = host.Memory{}
	pages.Forget()
}

// outcome is what becomes of what a call wrote.
type outcome int

const (
	applied outcome = iota
	failed
)

// Local has handler answer as it does in a space: one call at a time, all of its writes or none.
func Local(handler http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		access := host.Writes
		switch r.Method {
		case http.MethodGet, http.MethodHead, http.MethodOptions, "QUERY":
			access = host.Reads
		}
		caller, _ := r.Context().Value(calledBy{}).(host.Caller)
		var answered *Answer
		turn(access, caller, func() outcome {
			answered = Of(handler, r)
			if answered.Failed() {
				return failed
			}
			return applied
		})
		answered.To(w)
	})
}

// calledBy is what a request's context holds its caller under.
type calledBy struct{}

// By is the request as caller makes it.
func By(r *http.Request, caller host.Caller) *http.Request {
	return r.WithContext(context.WithValue(r.Context(), calledBy{}, caller))
}

// Call has caller call the procedure name.
func Call(caller host.Caller, name string, args [][]byte) (said []byte, err error) {
	turn(host.Writes, caller, func() outcome {
		if said, err = Run(name, args); err != nil {
			return failed
		}
		return applied
	})
	return said, err
}
