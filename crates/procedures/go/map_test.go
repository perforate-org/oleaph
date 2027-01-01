package oleaph

import (
	"fmt"
	"io"
	"iter"
	"math"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/oleaphtest"
)

type post struct {
	Author string
	Number uint32
}

type article struct {
	Title string   `json:"title"`
	Tags  []string `json:"tags"`
}

func TestAMapKeepsAValueForEachKey(t *testing.T) {
	oleaphtest.Empty(t)
	posts := NewMap[post, article]("posts")
	at := post{"alice", 1}
	if got, ok := posts.Get(at); ok || !reflect.DeepEqual(got, article{}) {
		t.Errorf("an empty map holds %v", got)
	}
	want := article{"Hello", []string{"a", "b"}}
	posts.Put(at, want)
	if got, ok := posts.Get(at); !ok || !reflect.DeepEqual(got, want) {
		t.Errorf("%v, %v", got, ok)
	}
	if held := string(host.Here.Dump()[0].Value); held != `{"title":"Hello","tags":["a","b"]}` {
		t.Error(held)
	}
	if !posts.Delete(at) || posts.Delete(at) {
		t.Error("Delete does not say whether there was one")
	}
	if _, ok := posts.Get(at); ok {
		t.Error("it is still there")
	}
}

func TestEntriesComeInTheOrderOfTheKeysPastAPage(t *testing.T) {
	oleaphtest.Empty(t)
	numbers := NewMap[int32, int32]("numbers")
	NewMap[int32, string]("number").Put(1, "of another map")
	NewMap[int32, string]("numbers2").Put(1, "of another map")
	const most = 3 * mostPage
	for i := int32(most); i > -most; i-- {
		numbers.Put(i, i*2)
	}
	next := int32(-most + 1)
	for key, value := range numbers.All() {
		if key != next || value != key*2 {
			t.Fatalf("%d: %d after %d", key, value, next-1)
		}
		next++
	}
	if next != most+1 {
		t.Errorf("ended before %d", next)
	}
	for key := range numbers.All() {
		if key != -most+1 {
			t.Fatal("went on after a break")
		}
		break
	}
}

func TestEntriesAreReadFromEitherEnd(t *testing.T) {
	oleaphtest.Empty(t)
	numbers := NewMap[uint16, string]("numbers")
	NewMap[uint16, string]("numbers0").Put(5, "of another map")
	const most = 1000
	for i := range uint16(most) {
		numbers.Put(i, "")
	}
	for name, read := range map[string]struct {
		got         iter.Seq2[uint16, string]
		first, last int
	}{
		"Backward":     {numbers.Backward(), most - 1, 0},
		"From":         {numbers.From(300), 300, most - 1},
		"Before":       {numbers.Before(300), 299, 0},
		"the first's":  {numbers.Before(1), 0, 0},
		"the last one": {numbers.From(most - 1), most - 1, most - 1},
	} {
		next, by := read.first, 1
		if read.last < read.first {
			by = -1
		}
		for key := range read.got {
			if int(key) != next {
				t.Fatalf("%s: %d, not %d", name, key, next)
			}
			next += by
		}
		if next != read.last+by {
			t.Errorf("%s ends before %d", name, next)
		}
	}
	for range numbers.Before(0) {
		t.Error("there is one before the first")
	}
	if n := numbers.Clear(); n != most {
		t.Errorf("Clear removes %d", n)
	}
	if left := len(host.Here.Dump()); left != 1 {
		t.Errorf("%d are left", left)
	}
}

func TestAValueExpires(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		oleaphtest.Empty(t)
		sessions := NewMap[string, int64]("sessions")
		sessions.Put("a", 1, ExpiresIn(time.Second))
		sessions.Put("b", 1, ExpiresIn(time.Second))
		sessions.Put("b", 2)
		time.Sleep(time.Second - time.Millisecond)
		if sum := Add(sessions, "a", 1); sum != 2 {
			t.Error(sum)
		}
		time.Sleep(time.Millisecond)
		if _, ok := sessions.Get("a"); ok {
			t.Error("it is still there")
		}
		for key := range sessions.All() {
			if key != "b" {
				t.Errorf("%s is still there", key)
			}
		}
		if sum := Add(sessions, "a", 1); sum != 1 {
			t.Errorf("counts on from what expired: %d", sum)
		}
	})
	if refusalOf(func() { ExpiresIn(0) }) != nil {
		t.Error("refused before it is used")
	}
	if refusalOf(func() { NewMap[string, int]("m").Put("a", 1, ExpiresIn(0)) }) == nil {
		t.Error("a value that lasts no time is kept")
	}
}

func TestUnderIsThoseThatBeginWithIt(t *testing.T) {
	oleaphtest.Empty(t)
	posts := NewMap[post, int]("posts")
	for i, at := range []post{{"al", 1}, {"alice", 2}, {"alice", 1}, {"alicia", 1}} {
		posts.Put(at, i)
	}
	var got []string
	for at, value := range posts.Under("alice") {
		got = append(got, fmt.Sprint(at, value))
	}
	if want := []string{"{alice 1} 2", "{alice 2} 1"}; !reflect.DeepEqual(got, want) {
		t.Error(got)
	}
	if n := posts.ClearUnder("alice"); n != 2 {
		t.Errorf("ClearUnder removes %d", n)
	}
	if _, ok := posts.Get(post{"alicia", 1}); !ok {
		t.Error("ClearUnder removes too much")
	}
	if refusalOf(func() { posts.Under(1) }) == nil {
		t.Error("a key that begins with a string is asked for by an integer")
	}
}

func TestAddCountsFromZeroAndRefusesWhatDoesNotFit(t *testing.T) {
	oleaphtest.Empty(t)
	counts := NewMap[string, int64]("counts")
	if sum := Add(counts, "a", -3); sum != -3 {
		t.Error(sum)
	}
	if sum := Add(counts, "a", 0); sum != -3 {
		t.Error(sum)
	}
	if sum := Add(counts, "a", math.MaxInt64); sum != math.MaxInt64-3 {
		t.Error(sum)
	}
	why, _ := refusalOf(func() { Add(counts, "a", 4) }).(*Refused)
	if why == nil || why.Error() != "oleaph: "+host.Overflow {
		t.Error(why)
	}
	NewMap[string, string]("counts").Put("b", "ten")
	why, _ = refusalOf(func() { Add(counts, "b", 1) }).(*Refused)
	if why == nil || why.Error() != "oleaph: "+host.NotAnInteger {
		t.Error(why)
	}
	if _, ok := refusalOf(func() { counts.Get("b") }).(*Refused); !ok {
		t.Error("text reads as an integer")
	}
}

func TestTextThatIsNotUTF8IsRefused(t *testing.T) {
	oleaphtest.Empty(t)
	texts := NewMap[string, string]("texts")
	if _, ok := refusalOf(func() { texts.Put("a", "\xff") }).(*Refused); !ok {
		t.Error("kept")
	}
	if _, ok := refusalOf(func() { texts.Put("\xff", "a") }).(*Refused); !ok {
		t.Error("kept at a key")
	}
	if _, ok := refusalOf(func() { NewCounter("c").Of("\xff").Add(1) }).(*Refused); !ok {
		t.Error("kept in a scope")
	}
}

func TestACallWritesAllOrNothing(t *testing.T) {
	oleaphtest.Empty(t)
	counts := NewMap[string, int]("counts")
	mux := http.NewServeMux()
	mux.HandleFunc("/{then}", func(w http.ResponseWriter, r *http.Request) {
		counts.Put("new", 1)
		counts.Put("old", Add(counts, "old", 1)*10)
		counts.Delete("gone")
		switch r.PathValue("then") {
		case "panic":
			fmt.Fprint(w, "half an answer")
			panic("halfway")
		case "fail":
			http.Error(w, "sorry", http.StatusServiceUnavailable)
		case "refuse":
			http.Error(w, "no", http.StatusConflict)
		}
	})
	handler := oleaphtest.Handler(mux)
	ask := func(method, path string) (int, string) {
		answered := httptest.NewRecorder()
		handler.ServeHTTP(answered, httptest.NewRequest(method, path, nil))
		body, _ := io.ReadAll(answered.Body)
		return answered.Code, string(body)
	}
	counts.Put("old", 1)
	counts.Put("gone", 1)
	before := fmt.Sprint(host.Here.Dump())
	for _, asked := range []struct {
		method, path string
		status       int
		body         string
	}{
		{"POST", "/panic", 500, "Internal Server Error\n"},
		{"POST", "/fail", 503, "sorry\n"},
		{"GET", "/get", 500, "Internal Server Error\n"},
	} {
		if status, body := ask(asked.method, asked.path); status != asked.status || body != asked.body {
			t.Errorf("%s %s answers %d %q", asked.method, asked.path, status, body)
		}
		if after := fmt.Sprint(host.Here.Dump()); after != before {
			t.Errorf("%s %s has written", asked.method, asked.path)
		}
	}
	if status, _ := ask("POST", "/refuse"); status != 409 {
		t.Error(status)
	}
	if old, _ := counts.Get("old"); old != 20 {
		t.Errorf("an answer below 500 has written %d", old)
	}
}

func TestAnAnswerIsAsNetHTTPWouldSendIt(t *testing.T) {
	answers := func(handler http.HandlerFunc) *http.Response {
		answered := httptest.NewRecorder()
		calls.Of(handler, httptest.NewRequest("GET", "/", nil)).To(answered)
		return answered.Result()
	}
	got := answers(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("A", "1")
		w.WriteHeader(http.StatusEarlyHints)
		w.WriteHeader(http.StatusCreated)
		w.WriteHeader(http.StatusOK)
		w.Header().Set("A", "2")
		fmt.Fprint(w, "<html>")
	})
	if got.StatusCode != 201 || got.Header.Get("A") != "1" || !strings.HasPrefix(got.Header.Get("Content-Type"), "text/html") {
		t.Error(got.StatusCode, got.Header)
	}
	got = answers(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/css")
		fmt.Fprint(w, "<html>")
	})
	if got.StatusCode != 200 || got.Header.Get("Content-Type") != "text/css" {
		t.Error(got.StatusCode, got.Header)
	}
	if got = answers(func(http.ResponseWriter, *http.Request) {}); got.StatusCode != 200 {
		t.Error(got.StatusCode)
	}
}

// refusalOf is what f panics with.
func refusalOf(f func()) (why any) {
	defer func() { why = recover() }()
	f()
	return nil
}

// failing does and then fails.
func failing(do func()) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		do()
		w.WriteHeader(http.StatusInternalServerError)
	})
}

func recorder() http.ResponseWriter { return httptest.NewRecorder() }

func request(method string) *http.Request { return httptest.NewRequest(method, "/", nil) }
