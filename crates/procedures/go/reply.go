package oleaph

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"math"
	"net/http"
	"reflect"
	"time"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
)

// Reply takes the answers to requests that an app sends: each in a call of its own, as no call waits for
// a server.
type Reply[C any] struct {
	name string
	held held[C]
	most uint32
}

// LargestAnswer is the most bytes that the body of an answer may have, unless [Reply.AtMost] says less.
const LargestAnswer = 1 << 20

// NewReply declares the reply name, which gives answers to then. Declare it once, in a variable of the
// package.
//
//	var paid = oleaph.NewReply("paid", func(o Order, res *http.Response, err error) { … })
//
//	req, _ := http.NewRequest("POST", "https://pay.example/charges", body)
//	paid.Send(req, order)
//
// It is given what was sent along, and either an answer, of any status, or an error: an [Unanswered].
// If it panics, none of its writes apply, and it is not run again. An answer may come once the app has a
// new version, so keep the reply's name, and what it can read.
func NewReply[C any](name string, then func(about C, answer *http.Response, err error)) Reply[C] {
	r := Reply[C]{"reply:" + name, heldAs[C](), LargestAnswer}
	calls.Declare(r.name, calls.OfShard(func(args [][]byte) ([]byte, error) {
		if len(args) < 2 {
			return nil, errNoAnswer
		}
		about := r.held.read([]byte(r.name), args[0])
		answer, err := answered(args[1:])
		if errors.Is(err, errNoAnswer) {
			return nil, err
		}
		then(about, answer, err)
		return nil, nil
	}))
	return r
}

// AtMost is the reply for answers of at most so many bytes: a larger one is [ErrTooLarge]. What is not
// read costs nothing.
func (r Reply[C]) AtMost(size int) Reply[C] {
	if size < 0 || size > math.MaxUint32 {
		panic(fmt.Sprintf("oleaph: an answer of at most %d bytes", size))
	}
	r.most = uint32(size)
	return r
}

// Send sends the request once this call applies, and none if it fails. It is a write.
//
// The space must let its apps call there: "oleaph outcalls" says where. A server may get a request
// twice, with the same header Idempotency-Key: it should do it once.
//
// In a space of nodes that do not trust each other, several of them send it, and the answer is one that
// enough of them got alike. So one that holds the time, say, is [ErrDisagreed]. And each of them sees
// the request: put no secret in it.
func (r Reply[C]) Send(request *http.Request, about C) {
	host.DB.Send(asked(request, r.handling(about), r.most))
}

// AskDaemon asks the request of the program of a daemon of the space, once this call applies: its URL is
// a path, such as "/digest?day=1". It is a write.
//
// The program may take minutes, and need not run yet: the request waits for up to four days, or for as
// long as [Within] says.
func (r Reply[C]) AskDaemon(daemon string, request *http.Request, about C, options ...AskOption) {
	askDaemon(daemon, asked(request, r.handling(about), r.most), options)
}

// AskDaemon asks the request of the program of a daemon as [Reply.AskDaemon] does, for an app that needs
// no answer.
func AskDaemon(daemon string, request *http.Request, options ...AskOption) {
	askDaemon(daemon, asked(request, host.Handling{}, LargestAnswer), options)
}

// AskOption says how a daemon is asked.
type AskOption func(within *uint64)

// Within has the request wait for so long and no longer: then the answer is [ErrExpired].
func Within(d time.Duration) AskOption { return func(within *uint64) { *within = millisOf(d) } }

func askDaemon(daemon string, request host.Request, options []AskOption) {
	within := uint64(host.Lasts)
	for _, option := range options {
		option(&within)
	}
	host.DB.Send(host.DaemonRequest{Daemon: daemon, Request: request, Within: within})
}

func (r Reply[C]) handling(about C) host.Handling {
	return host.Handling{Handler: r.name, Context: r.held.bytes(about)}
}

func asked(r *http.Request, handling host.Handling, most uint32) host.Request {
	method := r.Method
	if method == "" {
		method = http.MethodGet
	}
	if !host.CanAsk(method) {
		host.Refuse(fmt.Sprintf("a request cannot have the method %s", method))
	}
	asked := host.Request{Handling: handling, Method: method, URL: r.URL.String(), Limit: most}
	for name, values := range r.Header {
		for _, value := range values {
			asked.Header = append(asked.Header, host.Field{Name: name, Value: []byte(value)})
		}
	}
	if r.Body != nil {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			host.Refuse(fmt.Sprintf("the request's body cannot be read: %v", err))
		}
		asked.Body = body
	}
	return asked
}

// Unanswered is why no answer came.
type Unanswered string

// Error says why.
func (u Unanswered) Error() string { return "oleaph: " + string(u) }

// Why no answer came to a request, or to a [Message].
const (
	ErrTimedOut  Unanswered = "no answer came in time"
	ErrForbidden Unanswered = "the space does not let its apps call there"
	ErrTooLarge  Unanswered = "the answer is larger than was asked for"
	// The server could not be reached, or did not speak HTTP.
	ErrFailed Unanswered = "the request could not be sent, or its answer not be read"
	// There is no such app, it is paused, or the space takes no requests for the daemon.
	ErrRefused Unanswered = "the app or the daemon does not take it"
	// A message was not delivered within the hour, or a daemon's program did not answer in the time given.
	ErrExpired Unanswered = "nobody took it in time"
	// It was done, or not: whoever was asked no longer knows.
	ErrUnknown Unanswered = "it may have been done"
	// The nodes that sent it were answered each otherwise.
	ErrDisagreed Unanswered = "the server answered each node otherwise"
	// The daemon's program failed at it each time that it tried.
	ErrGivenUp Unanswered = "the daemon's program failed at it"
)

// unanswered is what a handler is given in place of an answer.
var unanswered = map[byte]Unanswered{
	1: ErrTimedOut, 2: ErrForbidden, 3: ErrTooLarge, 4: ErrFailed, 5: ErrRefused, 6: ErrExpired,
	10: ErrUnknown, 11: ErrDisagreed, 12: ErrGivenUp,
}

var errNoAnswer = errors.New("the call brings no answer")

// why is why there is no answer, if that is all that args say.
func why(args [][]byte) error {
	if len(args) == 1 && len(args[0]) == 1 {
		if why, is := unanswered[args[0][0]]; is {
			return why
		}
	}
	return errNoAnswer
}

// answered is the answer that args are: the status, the body, and the name and value of each header.
func answered(args [][]byte) (*http.Response, error) {
	status := args[0]
	if len(status) != 3 || status[0] != 0 || len(args)%2 != 0 {
		return nil, why(args)
	}
	code := int(status[1])<<8 | int(status[2])
	answer := &http.Response{
		Status: fmt.Sprintf("%d %s", code, http.StatusText(code)), StatusCode: code,
		Proto: "HTTP/1.1", ProtoMajor: 1, ProtoMinor: 1,
		Header: http.Header{}, Body: io.NopCloser(bytes.NewReader(args[1])), ContentLength: int64(len(args[1])),
	}
	for ; len(args) > 2; args = args[2:] {
		answer.Header.Add(string(args[2]), string(args[3]))
	}
	return answer, nil
}

// Message calls a procedure of another app of the space, which may lie on another shard, and takes what
// it returns: in a call of its own.
type Message[A, C, R any] struct {
	name      string
	app       string
	procedure string
	takes     arguments
	about     held[C]
}

// NewMessage declares the message name, which calls the procedure of app, and gives what it returns to
// then. Declare it once, in a variable of the package. A is the procedure's arguments, as [Query] says.
//
//	var charge = oleaph.NewMessage[Charge]("charge", "billing", "charge",
//		func(o Order, receipt Receipt, err error) { … })
//
//	charge.Send(Charge{Cents: 1200}, order)
//
// The error is a [Failure] if the procedure failed, and an [Unanswered] if the message or its answer got
// lost.
func NewMessage[A, C, R any](name, app, procedure string, then func(about C, returned R, err error)) Message[A, C, R] {
	m := Message[A, C, R]{"message:" + name, app, procedure, argumentsOf(reflect.TypeFor[A]()), heldAs[C]()}
	returns := argument[R]()
	calls.Declare(m.name, calls.OfShard(func(args [][]byte) ([]byte, error) {
		if len(args) < 2 {
			return nil, errNoAnswer
		}
		about := m.about.read([]byte(m.name), args[0])
		said, err := replied(args[1:])
		if errors.Is(err, errNoAnswer) {
			return nil, err
		}
		var returned R
		if err == nil {
			returned = returns.read([]byte(m.name), said)
		}
		then(about, returned, err)
		return nil, nil
	}))
	return m
}

// Send sends args once this call applies, and nothing if it fails. It is a write. The procedure runs
// once, or never.
func (m Message[A, C, R]) Send(args A, about C) {
	given, err := m.takes.put(reflect.ValueOf(&args).Elem())
	if err != nil {
		host.Refuse(err.Error())
	}
	host.DB.Send(host.Message{
		Handling: host.Handling{Handler: m.name, Context: m.about.bytes(about)},
		App:      m.app, Procedure: m.procedure, Args: given,
	})
}

// Failure is what a procedure of another app says of why it failed.
type Failure string

// Error is what it says.
func (f Failure) Error() string { return string(f) }

// What a message's handler is given before what the procedure says: that it returned, or failed.
const (
	returnedTag = 7
	failedTag   = 8
)

func replied(args [][]byte) ([]byte, error) {
	if len(args) == 2 && len(args[0]) == 1 {
		switch args[0][0] {
		case returnedTag:
			return args[1], nil
		case failedTag:
			return nil, Failure(args[1])
		}
	}
	return nil, why(args)
}
