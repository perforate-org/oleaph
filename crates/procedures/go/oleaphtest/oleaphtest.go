// Package oleaphtest is for the tests of an app, which "go test" runs with no node of Oleaph.
//
// In a test, what the app keeps is in a database in memory. It holds maps, sets, cells, journals,
// queues, limits, volumes and what is made of them:
//
//	func TestOneLikesAPostOnce(t *testing.T) {
//		oleaphtest.Empty(t)
//		if !likes.Of("post").Add("ann") || likes.Of("post").Add("ann") {
//			t.Error("ann likes it twice")
//		}
//	}
//
// To test what expires, run the test in a [testing/synctest] bubble, where [time.Sleep] moves the clock
// on without waiting.
//
// There is one database in the process, so tests that use it cannot run in parallel.
package oleaphtest

import (
	"net/http"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/pages"
)

// TB is what is needed of a [testing.TB].
type TB interface {
	Helper()
	Cleanup(func())
}

// Empty has the test begin with nothing in the database, and leave nothing there.
func Empty(t TB) {
	t.Helper()
	empty()
	t.Cleanup(empty)
}

func empty() {
	*host.Here = host.Memory{}
	pages.Forget()
}

// Handler answers as handler does in a space: one call at a time, all of its writes or none, and none
// in a GET. Give it to [net/http/httptest].
func Handler(handler http.Handler) http.Handler { return calls.Local(handler) }
