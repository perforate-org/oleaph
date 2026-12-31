package main

import (
	"errors"
	"fmt"
	"io"
	"net/http"
	"slices"
	"strings"
	"time"

	"github.com/perforate-org/oleaph-go"
)

var (
	log    = oleaph.NewJournal[string]("log")
	remind = oleaph.NewTask("remind", func(words []string) {
		log.Append(fmt.Sprint(time.Now().UnixMilli(), words))
		if slices.Contains(words, "bad") {
			panic("a bad reminder")
		}
		oleaph.Publish("log", strings.Join(words, " "))
	})
	sweeping = oleaph.Every("sweep", time.Minute, func(due time.Time) {
		log.Append(fmt.Sprint("sweep ", due.UnixMilli()))
	})
	paid = oleaph.NewReply("paid", func(order string, answer *http.Response, err error) {
		if err != nil {
			log.Append(fmt.Sprint(order, " ", err))
			return
		}
		body, _ := io.ReadAll(answer.Body)
		log.Append(fmt.Sprint(order, " ", answer.StatusCode, " ", string(body), " ", answer.Header.Get("Content-Type")))
	})
	double = oleaph.NewMessage[number]("doubled", "go", "double", func(of string, n int64, err error) {
		log.Append(fmt.Sprint(of, " ", n, " ", err))
	})
)

type number struct {
	Number int64 `json:"number" doc:"what is doubled"`
	Times  *int  `json:"times" doc:"how often, once if left out"`
}

func declare() {
	oleaph.Query("double", "Twice a number", func(n number) (int64, error) {
		if n.Number == 0 {
			return 0, errors.New("nothing to double")
		}
		for range *or(n.Times, new(1)) {
			n.Number *= 2
		}
		return n.Number, nil
	})
	oleaph.Update("note", "Writes a line", func(l struct{ Line string }) (string, error) {
		log.Append(l.Line)
		if l.Line == "" {
			return "", errors.New("an empty line")
		}
		return "noted " + l.Line, nil
	})
	http.HandleFunc("POST /later", func(_ http.ResponseWriter, r *http.Request) {
		wait, err := time.ParseDuration(r.FormValue("in"))
		if err != nil {
			wait = time.Minute
		}
		remind.After(wait, strings.Fields(r.FormValue("words")))
	})
	http.HandleFunc("POST /sweep", func(http.ResponseWriter, *http.Request) { sweeping.Start() })
	http.HandleFunc("POST /pay", func(_ http.ResponseWriter, r *http.Request) {
		request, _ := http.NewRequest("PUT", "https://pay.example/charge?a=b", strings.NewReader("1200"))
		request.Header.Set("X-Order", "7")
		paid.AtMost(1000).Send(request, r.FormValue("order"))
	})
	http.HandleFunc("POST /double", func(_ http.ResponseWriter, _ *http.Request) {
		double.Send(number{Number: 21}, "twice 21")
	})
	http.HandleFunc("GET /log", func(w http.ResponseWriter, _ *http.Request) {
		for _, line := range log.All() {
			fmt.Fprintln(w, line)
		}
	})
	http.HandleFunc("GET /who", func(w http.ResponseWriter, _ *http.Request) {
		who, person := oleaph.Caller()
		daemon, program := oleaph.CallerDaemon()
		fmt.Fprint(w, who, person, daemon, program)
	})
	http.HandleFunc("GET /page", func(w http.ResponseWriter, _ *http.Request) {
		oleaph.Cache(w, oleaph.Caching{Tags: []string{"page"}, MaxAge: time.Minute})
		fmt.Fprint(w, "page")
	})
	http.HandleFunc("POST /page", func(http.ResponseWriter, *http.Request) { oleaph.Invalidate("page") })
	http.Handle("POST /room", oleaph.Sockets{
		Open: func(s *oleaph.Socket, _ *http.Request) bool {
			s.Subscribe("log")
			s.Send("welcome " + s.ID())
			return true
		},
		Text: func(_ *oleaph.Socket, message string) { oleaph.Publish("log", message) },
	})
}

func or[T any](a, b *T) *T {
	if a != nil {
		return a
	}
	return b
}
