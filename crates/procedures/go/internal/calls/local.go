//go:build !wasip1

package calls

import (
	"net/http"
	"sync"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/pages"
)

// one is held by the call under way: there is one database, and calls run one after another.
var one sync.Mutex

// Local has handler answer as it does in a space: one call at a time, all of its writes or none.
func Local(handler http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		one.Lock()
		defer one.Unlock()
		access := host.Writes
		if r.Method == http.MethodGet || r.Method == http.MethodHead {
			access = host.Reads
		}
		host.Here.Begin(access)
		answered := Of(handler, r)
		if answered.Failed() {
			host.Here.Undo()
			// The pages that it wrote are not there.
			pages.Forget()
		} else {
			host.Here.End()
		}
		answered.To(w)
	})
}
