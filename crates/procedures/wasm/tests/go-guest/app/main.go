// The app of tests/go.rs that uses the standard library alone.
package main

import (
	crand "crypto/rand"
	"encoding/json"
	"fmt"
	"html/template"
	"math/rand/v2"
	"net/http"
	"time"

	"github.com/perforate-org/oleaph-go"
)

type message struct {
	By   string    `json:"by"`
	Text string    `json:"text"`
	At   time.Time `json:"at"`
}

type place struct {
	Room   string
	Number uint64
}

var (
	counts   = oleaph.NewMap[string, int64]("counts")
	messages = oleaph.NewMap[place, message]("messages")
	page     = template.Must(template.New("room").Parse(`<ul>{{range .}}<li>{{.Text}}</li>{{end}}</ul>`))
)

// visits is of the program as main left it: no call sees what another does to it.
var visits = 40

func main() {
	visits++
	http.HandleFunc("GET /{$}", func(w http.ResponseWriter, _ *http.Request) {
		visits++
		fmt.Fprint(w, "visit ", visits)
	})
	http.HandleFunc("POST /rooms/{room}", func(w http.ResponseWriter, r *http.Request) {
		var said message
		if err := json.NewDecoder(r.Body).Decode(&said); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		said.At = time.Now().UTC()
		number := oleaph.Add(counts, r.PathValue("room"), 1)
		messages.Put(place{r.PathValue("room"), uint64(number)}, said)
		fmt.Fprint(w, number)
	})
	http.HandleFunc("GET /rooms/{room}", func(w http.ResponseWriter, r *http.Request) {
		all := []message{}
		for _, m := range messages.Under(r.PathValue("room")) {
			all = append(all, m)
		}
		if r.URL.Query().Has("page") {
			_ = page.Execute(w, all)
			return
		}
		_ = json.NewEncoder(w).Encode(all)
	})
	http.HandleFunc("GET /written", func(http.ResponseWriter, *http.Request) { oleaph.Add(counts, "a", 1) })
	http.HandleFunc("POST /panic", func(w http.ResponseWriter, _ *http.Request) {
		oleaph.Add(counts, "a", 1)
		fmt.Fprint(w, "half an answer")
		panic("halfway")
	})
	http.HandleFunc("GET /chance", func(w http.ResponseWriter, _ *http.Request) {
		secret := make([]byte, 8)
		_, _ = crand.Read(secret)
		order := ""
		for letter := range map[string]bool{"a": true, "b": true, "c": true, "d": true, "e": true, "f": true} {
			order += letter
		}
		fmt.Fprint(w, secret, rand.Uint64(), order)
	})
	http.HandleFunc("GET /sleep", func(w http.ResponseWriter, _ *http.Request) {
		before := time.Now()
		time.Sleep(time.Hour)
		fmt.Fprint(w, before.UnixMilli(), " ", time.Since(before) >= time.Hour)
	})
	http.HandleFunc("POST /kept/{key}", keep)
	http.HandleFunc("GET /kept/{key}", kept)
	http.HandleFunc("GET /work", work)
	http.HandleFunc("POST /orders", dearer)
	declare()
	oleaph.Serve(http.DefaultServeMux)
}
