// Package fetch sends the HTTP requests of an app, for net/http.
package fetch

import (
	"bytes"
	"cmp"
	"context"
	"errors"
	"fmt"
	"io"
	"maps"
	"net/http"
	"runtime"
	"slices"
	"strconv"
	"time"

	wit "go.bytecodealliance.org/pkg/wit/types"
	outgoing "go.bytecodealliance.org/wasi/imports/wasi_http_0_2_8_outgoing_handler"
	types "go.bytecodealliance.org/wasi/imports/wasi_http_0_2_8_types"
	poll "go.bytecodealliance.org/wasi/imports/wasi_io_0_2_8_poll"
	streams "go.bytecodealliance.org/wasi/imports/wasi_io_0_2_8_streams"
)

// waiting is what each goroutine that awaits an answer waits for.
var waiting = map[*poll.Pollable]struct{}{}

// began counts the requests sent.
var began int

// Send sends r and waits for the answer, which it reads whole.
func Send(r *http.Request) (*http.Response, error) {
	var body []byte
	if r.Body != nil {
		read, err := io.ReadAll(r.Body)
		_ = r.Body.Close()
		if err != nil {
			return nil, err
		}
		body = read
	}
	if err := r.Context().Err(); err != nil {
		return nil, err
	}
	sent, err := request(r)
	if err != nil {
		return nil, err
	}
	out := sent.Body()
	if out.IsErr() {
		return nil, errors.New("oleaph: the request takes no body")
	}
	handled := outgoing.Handle(sent, wit.None[*types.RequestOptions]())
	if handled.IsErr() {
		return nil, told(handled.Err())
	}
	began++
	future := handled.Ok()
	defer future.Drop()
	if err := write(out.Ok(), body); err != nil {
		return nil, err
	}
	await(future.Subscribe())
	got := future.Get()
	if got.IsNone() || got.Some().IsErr() {
		return nil, errors.New("oleaph: no answer came")
	}
	if got.Some().Ok().IsErr() {
		return nil, told(got.Some().Ok().Err())
	}
	// The app's clock reads the moment that the answer came at.
	if until, ok := r.Context().Deadline(); ok && !time.Now().Before(until) {
		return nil, context.DeadlineExceeded
	}
	return response(r, got.Some().Ok().Ok())
}

// await waits until ready is. All goroutines run on one thread, which waits with the one that waits: so
// the others send theirs first, and then it waits for all.
func await(ready *poll.Pollable) {
	waiting[ready] = struct{}{}
	for !ready.Ready() {
		before := began
		runtime.Gosched()
		if began == before {
			poll.Poll(slices.SortedFunc(maps.Keys(waiting), func(a, b *poll.Pollable) int {
				return cmp.Compare(a.Handle(), b.Handle())
			}))
		}
	}
	delete(waiting, ready)
	ready.Drop()
}

func request(r *http.Request) (*types.OutgoingRequest, error) {
	fields := types.MakeFields()
	for _, name := range slices.Sorted(maps.Keys(r.Header)) {
		for _, value := range r.Header[name] {
			if set := fields.Append(name, []byte(value)); set.IsErr() {
				return nil, fmt.Errorf("oleaph: an app may not send the header %s", name)
			}
		}
	}
	sent := types.MakeOutgoingRequest(fields)
	sent.SetMethod(method(r.Method))
	sent.SetAuthority(wit.Some(cmp.Or(r.Host, r.URL.Host)))
	sent.SetPathWithQuery(wit.Some(r.URL.RequestURI()))
	switch r.URL.Scheme {
	case "http":
		sent.SetScheme(wit.Some(types.MakeSchemeHttp()))
	case "https":
		sent.SetScheme(wit.Some(types.MakeSchemeHttps()))
	default:
		return nil, fmt.Errorf("unsupported protocol scheme %q", r.URL.Scheme)
	}
	return sent, nil
}

func method(name string) types.Method {
	switch name {
	case "", http.MethodGet:
		return types.MakeMethodGet()
	case http.MethodHead:
		return types.MakeMethodHead()
	case http.MethodPost:
		return types.MakeMethodPost()
	case http.MethodPut:
		return types.MakeMethodPut()
	case http.MethodPatch:
		return types.MakeMethodPatch()
	case http.MethodDelete:
		return types.MakeMethodDelete()
	default:
		return types.MakeMethodOther(name)
	}
}

func write(out *types.OutgoingBody, body []byte) error {
	if len(body) > 0 {
		stream := out.Write().Ok()
		for part := range slices.Chunk(body, 4096) {
			if wrote := stream.BlockingWriteAndFlush(part); wrote.IsErr() {
				return errors.New("oleaph: the request's body is too large")
			}
		}
		stream.Drop()
	}
	if ended := types.OutgoingBodyFinish(out, wit.None[*types.Fields]()); ended.IsErr() {
		return told(ended.Err())
	}
	return nil
}

func response(r *http.Request, got *types.IncomingResponse) (*http.Response, error) {
	status := int(got.Status())
	header := http.Header{}
	fields := got.Headers()
	for _, field := range fields.Entries() {
		header.Add(field.F0, string(field.F1))
	}
	fields.Drop()
	body, err := read(got.Consume().Ok())
	got.Drop()
	if err != nil {
		return nil, err
	}
	length := int64(len(body))
	if r.Method == http.MethodHead {
		// It says how long the body would be.
		if length, err = strconv.ParseInt(header.Get("Content-Length"), 10, 64); err != nil {
			length = -1
		}
	}
	return &http.Response{
		Status:        fmt.Sprintf("%d %s", status, http.StatusText(status)),
		StatusCode:    status,
		Proto:         "HTTP/1.1",
		ProtoMajor:    1,
		ProtoMinor:    1,
		Header:        header,
		Body:          io.NopCloser(bytes.NewReader(body)),
		ContentLength: length,
		Request:       r,
	}, nil
}

func read(in *types.IncomingBody) ([]byte, error) {
	defer in.Drop()
	stream := in.Stream().Ok()
	defer stream.Drop()
	var body []byte
	for {
		part := stream.BlockingRead(64 << 10)
		if part.IsErr() {
			if why := part.Err(); why.Tag() == streams.StreamError_Closed {
				return body, nil
			}
			return nil, io.ErrUnexpectedEOF
		}
		body = append(body, part.Ok()...)
	}
}

// told says why there is no answer.
func told(why types.ErrorCode) error {
	switch why.Tag() {
	case types.ErrorCode_HttpRequestDenied:
		return errors.New("oleaph: the space does not let its apps call this server")
	case types.ErrorCode_ConnectionTimeout:
		return timeout{}
	case types.ErrorCode_HttpResponseBodySize:
		return errors.New("oleaph: the request or its answer is too large")
	case types.ErrorCode_ConnectionLimitReached:
		return errors.New("oleaph: a call may not send more requests")
	case types.ErrorCode_HttpRequestMethodInvalid:
		return errors.New("oleaph: an app may not send a request of this method")
	}
	return errors.New("oleaph: the server did not answer")
}

type timeout struct{}

func (timeout) Error() string   { return "oleaph: the server took too long" }
func (timeout) Timeout() bool   { return true }
func (timeout) Temporary() bool { return true }
