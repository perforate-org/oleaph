// An app that calls other servers with net/http as any program does.
package main

import (
	"bytes"
	"crypto/rand"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"sync"
	"time"

	"github.com/perforate-org/oleaph-go"
)

var (
	seats  = oleaph.NewMap[string, string]("seats")
	counts = oleaph.NewMap[string, int64]("counts")
	// A transport of its own, as many libraries make one.
	client = &http.Client{Timeout: 10 * time.Second, Transport: &http.Transport{MaxIdleConns: 4}}
)

func get(url string) (string, error) {
	answer, err := http.Get(url)
	if err != nil {
		return "", err
	}
	defer answer.Body.Close()
	body, err := io.ReadAll(answer.Body)
	return fmt.Sprint(answer.StatusCode, " ", string(body)), err
}

func main() {
	http.HandleFunc("GET /none", func(w http.ResponseWriter, _ *http.Request) { fmt.Fprint(w, "none") })
	http.HandleFunc("GET /one", func(w http.ResponseWriter, r *http.Request) {
		began := time.Now()
		said, err := get(r.FormValue("at") + "/hello?b=2&a=%2F1")
		fmt.Fprint(w, said, " ", err, " ", time.Since(began).Milliseconds())
	})
	http.HandleFunc("GET /all", func(w http.ResponseWriter, r *http.Request) {
		said := make([]string, 5)
		var all sync.WaitGroup
		for i := range said {
			all.Go(func() { said[i], _ = get(fmt.Sprint(r.FormValue("at"), "/n/", i)) })
		}
		all.Wait()
		fmt.Fprint(w, said)
	})
	http.HandleFunc("GET /chain", func(w http.ResponseWriter, r *http.Request) {
		said := "0"
		for range 3 {
			said, _ = get(r.FormValue("at") + "/after/" + said[len(said)-1:])
		}
		fmt.Fprint(w, said)
	})
	reserve := func(w http.ResponseWriter, r *http.Request, claims bool) {
		_, _ = counts.Get("price") // what all calls read
		seat := r.PathValue("seat")
		if by, taken := seats.Get(seat); taken {
			http.Error(w, "taken by "+by, http.StatusConflict)
			return
		}
		if claims {
			seats.Put(seat, r.FormValue("by"))
		}
		order, _ := json.Marshal(map[string]string{"seat": seat, "order": rand.Text()})
		paid, err := client.Post(r.FormValue("at")+"/pay", "application/json", bytes.NewReader(order))
		if err != nil {
			http.Error(w, err.Error(), http.StatusBadGateway)
			return
		}
		if paid.StatusCode != http.StatusOK {
			http.Error(w, "not paid", http.StatusInternalServerError)
			return
		}
		seats.Put(seat, r.FormValue("by"))
		fmt.Fprint(w, "yours")
	}
	http.HandleFunc("POST /reserve/{seat}", func(w http.ResponseWriter, r *http.Request) { reserve(w, r, false) })
	http.HandleFunc("POST /claim/{seat}", func(w http.ResponseWriter, r *http.Request) { reserve(w, r, true) })
	http.HandleFunc("GET /seats/{seat}", func(w http.ResponseWriter, r *http.Request) {
		by, _ := seats.Get(r.PathValue("seat"))
		fmt.Fprint(w, "by ", by)
	})
	oleaph.Serve(http.DefaultServeMux)
}
