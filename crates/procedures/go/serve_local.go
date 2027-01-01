//go:build !wasip1

package oleaph

import (
	"cmp"
	"log"
	"net/http"
	"os"

	"github.com/perforate-org/oleaph-go/internal/calls"
)

// Serve has handler answer the app's requests. Call it last in main.
//
// In a program that "go run" runs, it answers at localhost, on the port that the variable PORT says
// or 3000, one request at a time, from a database in memory. It returns only in an app that is built.
func Serve(handler http.Handler) {
	at := "localhost:" + cmp.Or(os.Getenv("PORT"), "3000")
	log.Printf("http://%s, from a database in memory", at)
	log.Fatal(http.ListenAndServe(at, calls.Developing(handler)))
}
