package oleaph_test

import (
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/perforate-org/oleaph-go"
	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/oleaphtest"
)

type order struct {
	ID    string
	Cents int64
}

type quote struct {
	Item  string  `json:"item" doc:"the item's name"`
	Count int     `json:"count"`
	Gift  bool    `json:"gift"`
	Code  *string `json:"code"`
	Raw   *[]byte `json:"raw"`
}

type price struct {
	Cents int64 `json:"cents"`
	note  string
	Note  string `json:"note,omitempty"`
}

var (
	log    = oleaph.NewJournal[string]("log")
	remind = oleaph.NewTask("remind", func(o order) {
		log.Append(fmt.Sprint("remind ", o))
		if o.ID == "bad" {
			panic("bad")
		}
	})
	sweeping = oleaph.Every("sweep", time.Minute, func(due time.Time) {
		log.Append("sweep " + due.UTC().Format("04:05"))
	})
	paid = oleaph.NewReply("paid", func(o order, answer *http.Response, err error) {
		if err != nil {
			log.Append(fmt.Sprint(o.ID, " ", err, " ", errors.Is(err, oleaph.ErrTooLarge)))
			return
		}
		body, _ := io.ReadAll(answer.Body)
		log.Append(fmt.Sprint(o.ID, " ", answer.Status, " ", string(body), " ", answer.Header.Get("X-A")))
	})
	charge = oleaph.NewMessage[quote]("charge", "billing", "charge", func(o order, p price, err error) {
		var failed oleaph.Failure
		log.Append(fmt.Sprint(o.ID, " ", p.Cents, " ", err, " ", errors.As(err, &failed)))
	})
)

func init() {
	oleaph.Query("quote", "What an item costs", func(q quote) (price, error) {
		if q.Count == 0 {
			return price{}, errors.New("none")
		}
		if q.Count < 0 {
			panic("a secret")
		}
		note := fmt.Sprint(q.Gift)
		if q.Code != nil {
			note += *q.Code
		}
		if q.Raw != nil {
			note += fmt.Sprint(*q.Raw)
		}
		return price{Cents: int64(q.Count) * 100, Note: note}, nil
	})
	oleaph.Update("log", "Logs a line", func(l struct{ Line string }) (bool, error) {
		log.Append(l.Line)
		return true, nil
	})
}

// logged is what was logged since the last time.
func logged() string {
	lines := []string{}
	for _, line := range log.All() {
		lines = append(lines, line)
	}
	log.Clear()
	return strings.Join(lines, "; ")
}

func expect(t *testing.T, got, want string) {
	t.Helper()
	if got != want {
		t.Errorf("got  %s\nwant %s", got, want)
	}
}

type answering func(*http.Request) (*http.Response, error)

func (a answering) RoundTrip(r *http.Request) (*http.Response, error) { return a(r) }

func TestATaskRunsWhenItIsDue(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		oleaphtest.Empty(t)
		remind.After(time.Hour, order{"late", 1})
		remind.At(time.Now().Add(time.Minute), order{"soon", 2})
		remind.After(0, order{"now", 3})
		remind.After(0, order{"bad", 4})
		oleaphtest.Outside{}.Settle()
		expect(t, logged(), "remind {now 3}")
		time.Sleep(time.Minute)
		oleaphtest.Outside{}.Settle()
		expect(t, logged(), "remind {soon 2}")
		time.Sleep(time.Hour)
		oleaphtest.Outside{}.Settle()
		oleaphtest.Outside{}.Settle()
		expect(t, logged(), "remind {late 1}")
	})
}

func TestAJobRunsOnceInEachPeriodUntilItIsStopped(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		oleaphtest.Empty(t)
		pass := func(d time.Duration) {
			time.Sleep(d)
			oleaphtest.Outside{}.Settle()
		}
		sweeping.Start()
		sweeping.Start()
		pass(59 * time.Second)
		expect(t, logged(), "")
		pass(time.Second)
		pass(time.Minute)
		expect(t, logged(), "sweep 01:00; sweep 02:00")
		pass(150 * time.Second)
		expect(t, logged(), "sweep 03:00")
		pass(30 * time.Second)
		expect(t, logged(), "sweep 05:00")
		sweeping.Stop()
		sweeping.StartAt(time.Now().Add(10 * time.Second))
		pass(time.Minute)
		expect(t, logged(), "sweep 05:10")
		sweeping.Stop()
		pass(time.Hour)
		expect(t, logged(), "")
		if sweeping.Running() {
			t.Error("it runs on")
		}
	})
}

func TestAReplyTakesWhatAServerAnswers(t *testing.T) {
	oleaphtest.Empty(t)
	send := func(id, method, url string, body string) {
		request, err := http.NewRequest(method, url, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("X-Key", "k")
		paid.AtMost(10).Send(request, order{ID: id})
	}
	send("one", "POST", "https://pay.example/a?b=c", "hi")
	send("large", "GET", "https://pay.example/large", "")
	send("down", "GET", "https://down.example/", "")
	oleaphtest.Outside{HTTP: answering(func(r *http.Request) (*http.Response, error) {
		if r.URL.Host == "down.example" {
			return nil, errors.New("down")
		}
		if r.URL.Path == "/large" {
			return &http.Response{StatusCode: 200, Body: io.NopCloser(strings.NewReader("0123456789a"))}, nil
		}
		body, _ := io.ReadAll(r.Body)
		return &http.Response{
			StatusCode: 404, Header: http.Header{"X-A": {"a"}},
			Body: io.NopCloser(strings.NewReader(r.Method + r.URL.RawQuery + r.Header.Get("X-Key") + string(body))),
		}, nil
	})}.Settle()
	expect(t, logged(), "one 404 Not Found POSTb=ckhi a; "+
		"large oleaph: the answer is larger than was asked for true; "+
		"down oleaph: the request could not be sent, or its answer not be read false")
	send("nobody", "GET", "https://pay.example/", "")
	oleaphtest.Outside{}.Settle()
	expect(t, logged(), "nobody oleaph: the app or the daemon does not take it false")
	defer func() {
		if recover() == nil {
			t.Error("a method that no request has")
		}
	}()
	send("odd", "TRACE", "https://pay.example/", "")
}

func TestADaemonIsAsked(t *testing.T) {
	oleaphtest.Empty(t)
	request, _ := http.NewRequest("POST", "/digest?day=1", nil)
	paid.AskDaemon("mailer", request, order{ID: "d"}, oleaph.Within(time.Hour))
	oleaph.AskDaemon("mailer", request)
	asked := 0
	oleaphtest.Outside{Daemon: func(name string, r *http.Request) (*http.Response, error) {
		asked++
		return &http.Response{StatusCode: 200, Body: io.NopCloser(strings.NewReader(name + r.URL.RequestURI()))}, nil
	}}.Settle()
	expect(t, fmt.Sprint(asked, " ", logged()), "2 d 200 OK mailer/digest?day=1 ")
}

func TestAMessageCallsAProcedureOfAnotherApp(t *testing.T) {
	oleaphtest.Empty(t)
	code := "c"
	charge.Send(quote{Item: "a", Count: 2, Gift: true, Code: &code}, order{ID: "one"})
	charge.Send(quote{Item: "a"}, order{ID: "two"})
	// The other app is this one.
	itself := oleaphtest.Outside{App: func(app, procedure string, args [][]byte) ([]byte, error) {
		if app != "billing" || procedure != "charge" {
			t.Error(app, procedure)
		}
		return oleaphtest.Call("quote", args...)
	}}
	itself.Settle()
	expect(t, logged(), "one 200 <nil> false; two 0 none true")
	charge.Send(quote{}, order{ID: "three"})
	oleaphtest.Outside{}.Settle()
	expect(t, logged(), "three 0 oleaph: the app or the daemon does not take it false")
}

func TestAProcedureReadsItsArguments(t *testing.T) {
	oleaphtest.Empty(t)
	call := func(name string, args ...string) string {
		var given [][]byte
		for _, arg := range args {
			given = append(given, []byte(arg))
		}
		said, err := oleaphtest.Call(name, given...)
		return fmt.Sprint(string(said), err)
	}
	expect(t, call("quote", "a", "2", "true"), `{"cents":200,"note":"true"}<nil>`)
	expect(t, call("quote", "a", "2", "false", "c", "\xc1"), `{"cents":200,"note":"falsec[193]"}<nil>`)
	expect(t, call("quote", "a", "2"), `no argument "gift"`)
	expect(t, call("quote", "a", "two", "true"), `the argument "count" is not a int`)
	expect(t, call("quote", "a", "2", "1"), `the argument "gift" is not a bool`)
	expect(t, call("quote", "a", "2", "true", "c", "d", "e"), "6 arguments of a procedure that takes 5")
	expect(t, call("quote", "a", "0", "true"), "none")
	expect(t, call("quote", "a", "-1", "true"), "the procedure failed")
	expect(t, call("nothing"), "no such procedure")
	expect(t, call("log", "l"), "true<nil>")
	expect(t, logged(), "l")

	cards := calls.Cards()
	card := cards[slices.IndexFunc(cards, func(c calls.Card) bool { return c.Name == "quote" })]
	want := calls.Card{
		Name: "quote", Description: "What an item costs", Access: host.Reads,
		Parameters: []calls.Parameter{
			{Name: "item", Description: "the item's name", Kind: calls.Text},
			{Name: "count", Kind: calls.Integer},
			{Name: "gift", Kind: calls.Boolean},
			{Name: "code", Kind: calls.Text, Need: calls.Optional},
			{Name: "raw", Kind: calls.Bytes, Need: calls.Optional},
		},
		Results: []string{"cents", "note"},
	}
	if !reflect.DeepEqual(card, want) {
		t.Errorf("got  %+v\nwant %+v", card, want)
	}
}

func TestOnlyTheDatabaseCallsWhatATimerDoes(t *testing.T) {
	oleaphtest.Empty(t)
	for _, name := range []string{"task:remind", "every:run:sweep", "every:tick:sweep", "reply:paid", "message:charge"} {
		_, err := calls.Call(host.Caller{Kind: host.Person}, name, [][]byte{[]byte(`{"ID":"x"}`), {9}})
		if err == nil {
			t.Errorf("anyone may call %s", name)
		}
	}
	expect(t, logged(), "")
}

func TestACallThatFailsSendsNothing(t *testing.T) {
	oleaphtest.Empty(t)
	served := httptest.NewServer(oleaphtest.Handler(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		remind.After(0, order{ID: r.URL.Path})
		oleaph.Publish("room", r.URL.Path)
		oleaph.Publish("room", []byte{1})
		if r.URL.Path == "/fails" {
			panic("fails")
		}
	})))
	defer served.Close()
	for _, path := range []string{"/fails", "/works"} {
		answer, err := http.Post(served.URL+path, "", nil)
		if err != nil {
			t.Fatal(err)
		}
		answer.Body.Close()
	}
	answer, err := http.Get(served.URL)
	if err != nil {
		t.Fatal(err)
	}
	answer.Body.Close()
	if answer.StatusCode != 500 {
		t.Error("a GET sends")
	}
	oleaphtest.Outside{}.Settle()
	expect(t, logged(), "remind {/works 0}")
	expect(t, fmt.Sprint(oleaphtest.AllPublished()), "[{room /works []} {room  [1]}]")
}

func TestTheCallerIsWhoSignedTheCall(t *testing.T) {
	oleaphtest.Empty(t)
	who, err := oleaph.ParsePrincipal("un4fu-tqaaa-aaaab-qadjq-cai")
	if err != nil || host.PrincipalOf(who.Bytes()) != who || len(who.Bytes()) != 10 {
		t.Fatal(who, err)
	}
	expect(t, string(host.PrincipalOf(nil)+" "+host.PrincipalOf([]byte{4})), "aaaaa-aa 2vxsx-fae")
	for _, not := range []string{"", "un4fu", "UN4FU-tqaaa-aaaab-qadjq-cai", "un4futqaaa-aaaab-qadjq-cai", "un4fu-tqaaa-aaaab-qadjq-caq"} {
		if _, err := oleaph.ParsePrincipal(not); err == nil {
			t.Errorf("%q is one", not)
		}
	}
	said := func(change func(*http.Request) *http.Request) string {
		w := httptest.NewRecorder()
		oleaphtest.Handler(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			who, person := oleaph.Caller()
			name, daemon := oleaph.CallerDaemon()
			fmt.Fprint(w, who, person, name, daemon)
		})).ServeHTTP(w, change(httptest.NewRequest("GET", "/", nil)))
		return w.Body.String()
	}
	expect(t, said(func(r *http.Request) *http.Request { return r }), "falsefalse")
	expect(t, said(func(r *http.Request) *http.Request { return oleaphtest.CalledBy(who, r) }), string(who)+"truefalse")
	expect(t, said(func(r *http.Request) *http.Request { return oleaphtest.CalledByDaemon("bot", r) }), "falsebottrue")
}

func TestAnAnswerIsKeptUntilWhatItReadChanges(t *testing.T) {
	oleaphtest.Empty(t)
	for want, caching := range map[string]oleaph.Caching{
		"[*] []":            {},
		"[*] [max-age=60]":  {MaxAge: time.Minute},
		"[] [max-age=3600]": {Until: oleaph.AgeEnds, MaxAge: time.Hour},
	} {
		w := httptest.NewRecorder()
		oleaph.Cache(w, caching)
		expect(t, fmt.Sprint(w.Header().Values("Oleaph-Kept-While"), " ", w.Header().Values("CDN-Cache-Control")), want)
	}
}

func TestATagSaysWhetherAnAnswerStillHolds(t *testing.T) {
	oleaphtest.Empty(t)
	header := func() string {
		w := httptest.NewRecorder()
		oleaph.Cache(w, oleaph.Caching{Tags: []string{"b", "a", "b"}, MaxAge: time.Minute, Stale: time.Hour})
		expect(t, w.Header().Get("CDN-Cache-Control"), "max-age=60, stale-while-revalidate=3600")
		return w.Header().Get("Oleaph-Kept-While")
	}
	// The key of "a" in the map "oleaph.tags".
	const keys = "b2xlYXBoLnRhZ3MAAWEAAQ, b2xlYXBoLnRhZ3MAAWIAAQ"
	expect(t, header(), keys)
	oleaph.Invalidate("a")
	changed := header()
	if !strings.HasPrefix(changed, "b2xlYXBoLnRhZ3MAAWEAAQ=") || !strings.HasSuffix(changed, ", b2xlYXBoLnRhZ3MAAWIAAQ") {
		t.Error(changed)
	}
}
