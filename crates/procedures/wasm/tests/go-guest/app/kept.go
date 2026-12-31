package main

import (
	"fmt"
	"net/http"
	"slices"
	"strings"
	"time"

	"github.com/perforate-org/oleaph-go"
)

var (
	words    = oleaph.NewSet[string]("words")
	latest   = oleaph.NewCell[string]("latest")
	calls    = oleaph.NewCounter("calls")
	attempts = oleaph.NewLimit("attempts", 3, time.Minute)
	history  = oleaph.NewJournal[string]("history", oleaph.MaxLength(4))
	waiting  = oleaph.NewQueue[string]("waiting")
	file     = oleaph.NewVolume("file")
	sessions = oleaph.NewMap[string, string]("sessions")
	tops     = oleaph.NewType("top", func(s oleaph.Scope) top {
		return top{s.Map[string, int64]("scores"), s.Set[score]("order")}
	}).Named("tops")
)

type score struct {
	Of   int64
	Name string
}

// top is a type of the app's own.
type top struct {
	scores oleaph.Map[string, int64]
	order  oleaph.Set[score]
}

func (t top) add(name string) {
	sum := oleaph.Add(t.scores, name, 1)
	t.order.Delete(score{sum - 1, name})
	t.order.Add(score{sum, name})
}

// keep puts a word into one of every type, and answers what they say to that.
func keep(w http.ResponseWriter, r *http.Request) {
	key, word := r.PathValue("key"), r.FormValue("word")
	taken := attempts.Of(key).Take()
	if !taken.OK {
		w.Header().Set("Retry-After", fmt.Sprint(taken.RetryAfter.Seconds()))
		http.Error(w, "too many", http.StatusTooManyRequests)
		return
	}
	latest.Of(key).Set(word)
	sessions.Put(key, word, oleaph.ExpiresIn(time.Minute))
	tops.Of(key).add(word)
	bytes := file.Of(key)
	if bytes.Pages() == 0 {
		bytes.Grow(2)
	}
	count := calls.Of(key).Add(1)
	_, _ = bytes.WriteAt([]byte(word), oleaph.PageSize-2+8*(count-1))
	waiting.Of(key).Push(word, word+"!")
	front, _ := waiting.Of(key).Pop()
	fmt.Fprint(w, taken.Left, " ", words.Of(key).Add(word), " ", count, " ", history.Of(key).Append(word, word+"?"), " ", front)
}

// kept answers what is in each.
func kept(w http.ResponseWriter, r *http.Request) {
	key := r.PathValue("key")
	last, _ := latest.Of(key).Get()
	session, _ := sessions.Get(key)
	read := make([]byte, 16)
	_, _ = file.Of(key).ReadAt(read, oleaph.PageSize-2)
	var said, best []string
	for number, word := range history.Of(key).All() {
		said = append(said, fmt.Sprint(number, word))
	}
	for at := range tops.Of(key).order.Backward() {
		best = append(best, fmt.Sprint(at.Name, at.Of))
	}
	fmt.Fprintf(w, "%v %s %s %d %v %d %q %v", slices.Collect(words.Of(key).All()), last, session,
		attempts.Of(key).Left(), said, waiting.Of(key).Len(), strings.TrimRight(string(read), "\x00"), best)
}
