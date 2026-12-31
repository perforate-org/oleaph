//go:build !wasip1

package oleaph

import (
	"cmp"
	"log"
	"net/http"
	"os"
	"sync"
)

var here = &memory{}

var host database = here

// Serve has handler answer the app's requests. Call it last in main.
//
// In a program that "go run" runs, it answers at localhost, on the port that the variable PORT says
// or 3000, one request at a time, from a database in memory. It returns only in an app that is built.
func Serve(handler http.Handler) {
	at := "localhost:" + cmp.Or(os.Getenv("PORT"), "3000")
	log.Printf("http://%s, from a database in memory", at)
	log.Fatal(http.ListenAndServe(at, local(handler)))
}

// local has handler answer as it does in a space: one call at a time, all of its writes or none.
func local(handler http.Handler) http.Handler {
	var one sync.Mutex
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		one.Lock()
		defer one.Unlock()
		if r.Method == http.MethodGet || r.Method == http.MethodHead {
			here.begin(reads)
		} else {
			here.begin(writes)
		}
		answered := answerOf(handler, r)
		if answered.failed() {
			here.undo()
		}
		answered.to(w)
	})
}
