package oleaph

import (
	"bytes"
	"io"
	"log"
	"net/http"
	"runtime/debug"
)

// answer is what a handler answers, held back until the call is over: a handler that panics halfway
// has answered nothing yet.
type answer struct {
	header http.Header
	// sent is the header as it was when the status was written: what changes later is not sent.
	sent   http.Header
	status int
	body   bytes.Buffer
}

// answerOf runs handler.
func answerOf(handler http.Handler, r *http.Request) (a *answer) {
	a = &answer{header: http.Header{}}
	defer func() {
		if why := recover(); why != nil {
			log.Printf("%s %s: %v\n%s", r.Method, r.URL.Path, why, debug.Stack())
			a = &answer{header: http.Header{}}
			http.Error(a, http.StatusText(http.StatusInternalServerError), http.StatusInternalServerError)
		}
	}()
	handler.ServeHTTP(a, r)
	a.WriteHeader(http.StatusOK)
	return a
}

// failed says whether none of the call's writes apply.
func (a *answer) failed() bool { return a.status >= http.StatusInternalServerError }

// to sends it.
func (a *answer) to(w http.ResponseWriter) {
	for name, values := range a.sent {
		w.Header()[name] = values
	}
	w.WriteHeader(a.status)
	_, _ = io.Copy(w, &a.body)
}

func (a *answer) Header() http.Header { return a.header }

// WriteHeader takes the first final status: the ones before it, such as 103, go unsent.
func (a *answer) WriteHeader(status int) {
	if a.status == 0 && status >= http.StatusOK {
		a.status, a.sent = status, a.header.Clone()
	}
}

func (a *answer) Write(b []byte) (int, error) {
	a.WriteHeader(http.StatusOK)
	if a.body.Len() == 0 && a.sent.Get("Content-Type") == "" && a.sent.Get("Content-Encoding") == "" && len(b) > 0 {
		a.sent.Set("Content-Type", http.DetectContentType(b))
	}
	return a.body.Write(b)
}

// Flush does nothing: an answer is sent whole. Handlers that stream ask for it.
func (a *answer) Flush() {}
