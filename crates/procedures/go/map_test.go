package oleaph

import (
	"fmt"
	"io"
	"math"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
)

// fresh has the test start from an empty database, as a call that writes.
func fresh(t *testing.T) {
	t.Helper()
	was := *here
	*here = memory{}
	t.Cleanup(func() { *here = was })
}

type post struct {
	Author string
	Number uint32
}

type article struct {
	Title string   `json:"title"`
	Tags  []string `json:"tags"`
}

func TestAMapKeepsAValueForEachKey(t *testing.T) {
	fresh(t)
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
	if held := string(here.held[0].value); held != `{"title":"Hello","tags":["a","b"]}` {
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
	fresh(t)
	numbers := NewMap[int32, int32]("numbers")
	NewMap[int32, string]("number").Put(1, "of another map")
	NewMap[int32, string]("numbers2").Put(1, "of another map")
	const most = 2*pageSize + pageSize/2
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

func TestUnderIsThoseThatBeginWithIt(t *testing.T) {
	fresh(t)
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
	if refusalOf(func() { posts.Under(1) }) == nil {
		t.Error("a key that begins with a string is asked for by an integer")
	}
}

func TestAddCountsFromZeroAndRefusesWhatDoesNotFit(t *testing.T) {
	fresh(t)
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
	if why == nil || why.Error() != "oleaph: "+overflow {
		t.Error(why)
	}
	NewMap[string, string]("counts").Put("b", "ten")
	why, _ = refusalOf(func() { Add(counts, "b", 1) }).(*Refused)
	if why == nil || why.Error() != "oleaph: "+notAnInteger {
		t.Error(why)
	}
	if _, ok := refusalOf(func() { counts.Get("b") }).(*Refused); !ok {
		t.Error("text reads as an integer")
	}
}

func TestTextThatIsNotUTF8IsRefused(t *testing.T) {
	fresh(t)
	texts := NewMap[string, string]("texts")
	if _, ok := refusalOf(func() { texts.Put("a", "\xff") }).(*Refused); !ok {
		t.Error("kept")
	}
}

func TestACallWritesAllOrNothing(t *testing.T) {
	fresh(t)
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
	handler := local(mux)
	ask := func(method, path string) (int, string) {
		answered := httptest.NewRecorder()
		handler.ServeHTTP(answered, httptest.NewRequest(method, path, nil))
		body, _ := io.ReadAll(answered.Body)
		return answered.Code, string(body)
	}
	counts.Put("old", 1)
	counts.Put("gone", 1)
	before := fmt.Sprint(here.held)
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
		if after := fmt.Sprint(here.held); after != before {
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
		answerOf(handler, httptest.NewRequest("GET", "/", nil)).to(answered)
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
