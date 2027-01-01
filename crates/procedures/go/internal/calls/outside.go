//go:build !wasip1

package calls

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"log"
	"net/http"
	"strings"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Outside is what an app has around it that is not there without a node.
type Outside struct {
	// HTTP answers requests.
	HTTP http.RoundTripper
	// Daemon answers those to the daemon of a name.
	Daemon func(name string, r *http.Request) (*http.Response, error)
	// App runs the procedure of another app.
	App func(app, procedure string, args [][]byte) ([]byte, error)
}

// What a handler is given after its context, in place of an answer or before what a procedure said:
// reply.go of the package oleaph reads them.
const (
	timedOut    = 1
	tooLarge    = 3
	unreachable = 4
	refused     = 5
	returned    = 7
	threw       = 8
	fired       = 9
)

// patience is how long a server has to answer.
const patience = 10 * time.Second

// Do does errand, and has the app hear what it came to. A timer is taken to be due.
func (o Outside) Do(errand host.Errand) {
	switch e := errand.(type) {
	case host.Timer:
		tell(e.Handling, []byte{fired})
	case host.Request:
		tell(e.Handling, ask(e, o.HTTP)...)
	case host.DaemonRequest:
		var way http.RoundTripper
		if o.Daemon != nil {
			way = daemon{o, e.Daemon}
			e.URL = "http://" + e.Daemon + e.URL
		}
		tell(e.Handling, ask(e.Request, way)...)
	case host.Message:
		if o.App == nil {
			tell(e.Handling, []byte{refused})
			return
		}
		if said, err := o.App(e.App, e.Procedure, e.Args); err != nil {
			tell(e.Handling, []byte{threw}, []byte(err.Error()))
		} else {
			tell(e.Handling, []byte{returned}, said)
		}
	}
}

type daemon struct {
	Outside
	name string
}

func (d daemon) RoundTrip(r *http.Request) (*http.Response, error) { return d.Daemon(d.name, r) }

// tell calls the handler with what came of its errand.
func tell(to host.Handling, came ...[]byte) {
	if to.Handler == "" {
		return
	}
	args := append([][]byte{to.Context}, came...)
	if _, err := Call(host.Caller{Kind: host.Shard}, to.Handler, args); err != nil {
		log.Printf("%s: %v", to.Handler, err)
	}
}

// ask is what a handler is given of the answer to asked.
func ask(asked host.Request, way http.RoundTripper) [][]byte {
	if way == nil {
		return [][]byte{{refused}}
	}
	within, done := context.WithTimeout(context.Background(), patience)
	defer done()
	r, err := http.NewRequestWithContext(within, asked.Method, asked.URL, bytes.NewReader(asked.Body))
	if err != nil {
		return [][]byte{{unreachable}}
	}
	for _, field := range asked.Header {
		r.Header.Add(field.Name, string(field.Value))
	}
	answer, err := way.RoundTrip(r)
	if err != nil {
		return [][]byte{{lost(err)}}
	}
	defer answer.Body.Close()
	body, err := io.ReadAll(io.LimitReader(answer.Body, int64(asked.Limit)+1))
	if err != nil {
		return [][]byte{{lost(err)}}
	}
	if len(body) > int(asked.Limit) {
		return [][]byte{{tooLarge}}
	}
	said := [][]byte{{0, byte(answer.StatusCode >> 8), byte(answer.StatusCode)}, body}
	for name, values := range answer.Header {
		for _, value := range values {
			said = append(said, []byte(strings.ToLower(name)), []byte(value))
		}
	}
	return said
}

func lost(err error) byte {
	if errors.Is(err, context.DeadlineExceeded) {
		return timedOut
	}
	return unreachable
}

// Settle does every errand that is due, and those that they lead to, until none is.
func (o Outside) Settle() {
	for range mostRounds {
		due := take(func(e host.Errand) bool {
			timer, is := e.(host.Timer)
			_, message := e.(host.Published)
			return !message && (!is || timer.At <= host.Here.Now())
		})
		if len(due) == 0 {
			return
		}
		for _, errand := range due {
			o.Do(errand)
		}
	}
	panic(fmt.Sprintf("oleaphtest: what the app does leads to more even after %d rounds", mostRounds))
}

// mostRounds is how often what errands led to may lead to more before that is taken for having no end.
const mostRounds = 10_000

func take(are func(host.Errand) bool) []host.Errand {
	one.Lock()
	defer one.Unlock()
	return host.Here.Errands(are)
}

// Published is what was published since it was last asked for.
func Published() (all []host.Published) {
	for _, errand := range take(func(e host.Errand) bool { _, is := e.(host.Published); return is }) {
		all = append(all, errand.(host.Published))
	}
	return all
}
