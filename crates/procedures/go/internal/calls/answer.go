// Package calls runs a handler as a call of an app is run.
package calls

import (
	"bytes"
	"io"
	"log"
	"net/http"
	"runtime/debug"
)

// Answer is what a handler answers, held back until the call is over: a handler that panics halfway
// has answered nothing yet.
type Answer struct {
	header http.Header
	// sent is the header as it was when the status was written: what changes later is not sent.
	sent   http.Header
	status int
	body   bytes.Buffer
}

// Of runs handler.
func Of(handler http.Handler, r *http.Request) (a *Answer) {
	a = &Answer{header: http.Header{}}
	defer func() {
		if why := recover(); why != nil {
			log.Printf("%s %s: %v\n%s", r.Method, r.URL.Path, why, debug.Stack())
			a = &Answer{header: http.Header{}}
			http.Error(a, http.StatusText(http.StatusInternalServerError), http.StatusInternalServerError)
		}
	}()
	start()
	if r.Body != nil {
		r.Body = &body{from: r.Body}
	}
	handler.ServeHTTP(a, r)
	a.WriteHeader(http.StatusOK)
	return a
}

// Failed says whether none of the call's writes apply.
func (a *Answer) Failed() bool { return a.status >= http.StatusInternalServerError }

// To sends it.
func (a *Answer) To(w http.ResponseWriter) {
	for name, values := range a.sent {
		w.Header()[name] = values
	}
	w.WriteHeader(a.status)
	_, _ = io.Copy(w, &a.body)
}

func (a *Answer) Header() http.Header { return a.header }

// WriteHeader takes the first final status: the ones before it, such as 103, go unsent.
func (a *Answer) WriteHeader(status int) {
	if a.status == 0 && status >= http.StatusOK {
		a.status, a.sent = status, a.header.Clone()
	}
}

func (a *Answer) Write(b []byte) (int, error) {
	a.WriteHeader(http.StatusOK)
	if a.body.Len() == 0 && a.sent.Get("Content-Type") == "" && a.sent.Get("Content-Encoding") == "" && len(b) > 0 {
		a.sent.Set("Content-Type", http.DetectContentType(b))
	}
	return a.body.Write(b)
}

// Flush does nothing: an answer is sent whole. Handlers that stream ask for it.
func (a *Answer) Flush() {}
