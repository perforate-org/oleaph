// An app that calls other servers with net/http as any program does.
package main

import (
	"bytes"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/perforate-org/oleaph-go"
)

var (
	seats = oleaph.NewMap[string, string]("seats")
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
		count, _ := strconv.Atoi(r.FormValue("count"))
		said := make([]string, count)
		var all sync.WaitGroup
		for i := range said {
			all.Go(func() {
				answer, err := get(fmt.Sprint(r.FormValue("at"), "/n/", i))
				if err != nil {
					answer = err.Error()
				}
				said[i] = answer
			})
		}
		all.Wait()
		slices.Sort(said)
		fmt.Fprint(w, strings.Join(said, ","))
	})
	http.HandleFunc("GET /within", func(w http.ResponseWriter, r *http.Request) {
		most, _ := time.ParseDuration(r.FormValue("most"))
		hurried := &http.Client{Timeout: most}
		_, err := hurried.Get(r.FormValue("at"))
		var timed interface{ Timeout() bool }
		if errors.As(err, &timed) {
			fmt.Fprint(w, timed.Timeout())
			return
		}
		fmt.Fprint(w, "answered")
	})
	http.HandleFunc("GET /chain", func(w http.ResponseWriter, r *http.Request) {
		said := "0"
		for range 3 {
			said, _ = get(r.FormValue("at") + "/after/" + said[len(said)-1:])
		}
		fmt.Fprint(w, said)
	})
	// Several seats, with commas between them, are paid for together.
	http.HandleFunc("POST /claim/{seats}", func(w http.ResponseWriter, r *http.Request) {
		wanted := strings.Split(r.PathValue("seats"), ",")
		for _, seat := range wanted {
			if by, taken := seats.Get(seat); taken {
				http.Error(w, "taken by "+by, http.StatusConflict)
				return
			}
		}
		for _, seat := range wanted {
			seats.Put(seat, r.FormValue("by"))
		}
		free := func() {
			for _, seat := range wanted {
				seats.Delete(seat)
			}
		}
		order, _ := json.Marshal(map[string]string{"seat": r.PathValue("seats"), "order": rand.Text()})
		paid, err := client.Post(r.FormValue("at")+"/pay", "application/json", bytes.NewReader(order))
		if err != nil {
			free()
			http.Error(w, err.Error(), http.StatusBadGateway)
			return
		}
		defer paid.Body.Close()
		if paid.StatusCode != http.StatusOK {
			free()
			http.Error(w, "not paid", http.StatusPaymentRequired)
			return
		}
		fmt.Fprint(w, "yours")
	})
	http.HandleFunc("GET /seats/{seat}", func(w http.ResponseWriter, r *http.Request) {
		by, _ := seats.Get(r.PathValue("seat"))
		fmt.Fprint(w, "by ", by)
	})
	oleaph.Serve(http.DefaultServeMux)
}
