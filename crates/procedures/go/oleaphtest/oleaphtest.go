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
// What a call sends waits until [Outside.Settle] has it done:
//
//	remind.After(time.Hour, Reminder{Of: "milk"})
//	time.Sleep(time.Hour)
//	oleaphtest.Outside{}.Settle()
//
// There is one database in the process, so tests that use it cannot run in parallel.
package oleaphtest

import (
	"net/http"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
)

// TB is what is needed of a [testing.TB].
type TB interface {
	Helper()
	Cleanup(func())
}

// Empty has the test begin with nothing in the database, and leave nothing there.
func Empty(t TB) {
	t.Helper()
	calls.Empty()
	t.Cleanup(calls.Empty)
}

// Handler answers as handler does in a space: one call at a time, all of its writes or none, and none
// in a GET. Give it to [net/http/httptest].
func Handler(handler http.Handler) http.Handler { return calls.Local(handler) }

// CalledBy is the request as who signs it. ("oleaph.Caller" names who.)
func CalledBy(who host.Principal, r *http.Request) *http.Request {
	return calls.By(r, host.Caller{Kind: host.Person, Principal: who})
}

// CalledByDaemon is the request as the program of the daemon of that name makes it.
func CalledByDaemon(name string, r *http.Request) *http.Request {
	return calls.By(r, host.Caller{Kind: host.Program, Daemon: name})
}

// Outside is what the test puts in the place of all that an app calls. What is nil takes nothing: the
// app hears that the request was refused.
type Outside struct {
	// HTTP answers what "Send" of an oleaph.Reply sends.
	HTTP http.RoundTripper
	// Daemon answers what the program of a daemon is asked. The request's URL has the daemon's name for
	// its host.
	Daemon func(name string, r *http.Request) (*http.Response, error)
	// App runs a procedure of another app, with its arguments in bytes, and returns what it returns.
	App func(app, procedure string, args [][]byte) ([]byte, error)
}

// Settle does what the calls so far sent, each part in a call of the app as in a space, and then what
// those sent, until nothing is left that is due. Timers that are not due wait on.
func (o Outside) Settle() { calls.Outside(o).Settle() }

// Published is a message that the app has published: Text, or Bytes.
type Published struct {
	Channel string
	Text    string
	Bytes   []byte
}

// AllPublished is what the app has published since it was last asked for.
func AllPublished() (all []Published) {
	for _, message := range calls.Published() {
		said := Published{Channel: message.Channel}
		if message.Kind == host.Text {
			said.Text = string(message.Content)
		} else {
			said.Bytes = message.Content
		}
		all = append(all, said)
	}
	return all
}

// Call calls a procedure of the app by its name, with its arguments in bytes, as another app does.
func Call(name string, args ...[]byte) ([]byte, error) {
	return calls.Call(host.Caller{Kind: host.Shard}, name, args)
}
