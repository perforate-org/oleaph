// A program that is no app: it draws a secret as it is built, when every copy would get the same.
package main

import (
	"crypto/rand"
	"net/http"

	"github.com/perforate-org/oleaph-go"
)

var secret = rand.Text()

func main() {
	oleaph.Serve(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write([]byte(secret)) }))
}
