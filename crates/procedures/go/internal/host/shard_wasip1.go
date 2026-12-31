package host

import (
	"time"
	_ "unsafe" // for go:linkname

	wit "go.bytecodealliance.org/pkg/wit/types"

	callers "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_caller"
	channels "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_channels"
	keys "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_keys"
	outcalls "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_outcalls"
)

// imports is every function of the database. Each app imports them all, used or not: a function that is
// imported moves the numbers of all others, and apps share the standard library only where its code,
// numbers and all, is the same. The linker drops what no code that runs refers to: Keep does.
var (
	imports = [...]any{
		keys.Get, keys.Put, keys.PutExpiring, keys.Take, keys.Add, keys.Entries, keys.EntriesBack,
		keys.RemoveEntries, keys.EntriesPacked, keys.GetPacked, keys.PutPacked,
		callers.Get, callers.Daemon, channels.Publish,
		outcalls.Send, outcalls.SendMessage, outcalls.CallDaemon, outcalls.Schedule,
	}
	imported *[len(imports)]any
)

// Keep has the app keep every import. Call it in what is run as the app is built.
func Keep() { imported = &imports }

// DB is the database that the call runs in.
var DB Database = shard{}

// shard is the database that the call runs in.
type shard struct{}

// began is the moment of the call: a sleep moves the clock on, and not this.
var began uint64

// Begin begins the call.
func Begin() {
	reseed()
	began = uint64(time.Now().UnixMilli())
}

// reseed has math/rand and the order of maps follow the call.
//
//go:linkname reseed runtime.oleaphReseed
func reseed()

func allowed[T any](result wit.Result[T, keys.Refusal]) T {
	if result.IsErr() {
		switch result.Err() {
		case keys.Refusal_ReadOnly:
			Refuse(ReadOnly)
		case keys.Refusal_NotAnInteger:
			Refuse(NotAnInteger)
		case keys.Refusal_Overflow:
			Refuse(Overflow)
		default:
			Refuse("the call did not declare the key")
		}
	}
	return result.Ok()
}

func given(held wit.Option[[]byte]) ([]byte, bool) {
	if held.IsNone() {
		return nil, false
	}
	return held.Some(), true
}

// upTo is the end of a range.
func upTo(end []byte) wit.Option[[]byte] {
	if end == nil {
		return wit.None[[]byte]()
	}
	return wit.Some(end)
}

func (shard) Now() uint64 { return began }

func (shard) Get(key []byte) ([]byte, bool) { return given(allowed(keys.Get(key))) }

func (shard) Put(key, value []byte, millis uint64) bool {
	if millis == Lasts {
		return allowed(keys.Put(key, value)).IsSome()
	}
	return allowed(keys.PutExpiring(key, value, millis)).IsSome()
}

func (shard) Take(key []byte) ([]byte, bool) { return given(allowed(keys.Take(key))) }

func (shard) Add(key []byte, by int64) int64 { return allowed(keys.Add(key, uint64(by))) }

func (shard) Entries(start, end []byte, limit uint32, order Order) []Entry {
	list := keys.Entries
	if order == Descending {
		list = keys.EntriesBack
	}
	found := allowed(list(start, upTo(end), limit))
	entries := make([]Entry, len(found))
	for i, e := range found {
		entries[i] = Entry{Key: e.F0, Value: e.F1}
	}
	return entries
}

func (shard) Remove(start, end []byte, limit uint32) uint32 {
	return allowed(keys.RemoveEntries(start, upTo(end), limit))
}

func (shard) Send(errand Errand) {
	switch e := errand.(type) {
	case Request:
		sent(outcalls.Send(e.asked()))
	case DaemonRequest:
		within := wit.None[uint64]()
		if e.Within != Lasts {
			within = wit.Some(e.Within)
		}
		result := outcalls.CallDaemon(e.Daemon, e.asked(), within)
		if result.IsErr() {
			switch result.Err() {
			case outcalls.Unasked_Misnamed:
				Refuse(misnamed("daemon", e.Daemon))
			case outcalls.Unasked_TooLarge:
				Refuse(TooLarge)
			}
		}
		sent(result)
	case Message:
		result := outcalls.SendMessage(outcalls.Message{
			App: e.App, Procedure: e.Procedure, Args: e.Args, Handler: e.Handler, Context: e.Context,
		})
		if result.IsErr() && result.Err() == outcalls.Unsent_Misnamed {
			Refuse(misnamed("app", e.App))
		}
		sent(result)
	case Timer:
		sent(outcalls.Schedule(outcalls.Timer{At: e.At, Handler: e.Handler, Context: e.Context}))
	case Published:
		message := channels.MakeMessageBinary(e.Content)
		if e.Kind == Text {
			message = channels.MakeMessageText(string(e.Content))
		}
		sent(channels.Publish(e.Channel, message))
	}
}

// sent panics if the host has not taken the errand, as it does of a call that only reads.
func sent(result wit.Result[wit.Unit, uint8]) {
	if result.IsErr() {
		Refuse(ReadOnly)
	}
}

func (r Request) asked() outcalls.Request {
	asked := outcalls.Request{
		Method: methods[r.Method], Url: r.URL, Body: r.Body, Limit: r.Limit, Handler: r.Handler, Context: r.Context,
	}
	for _, field := range r.Header {
		asked.Headers = append(asked.Headers, wit.Tuple2[string, []byte]{F0: field.Name, F1: field.Value})
	}
	return asked
}

func (shard) Caller() Caller {
	switch who := callers.Get(); who.Tag() {
	case callers.Caller_Principal:
		return Caller{Kind: Person, Principal: PrincipalOf(who.Principal())}
	case callers.Caller_Shard:
		return Caller{Kind: Shard}
	}
	if daemon := callers.Daemon(); daemon.IsSome() {
		return Caller{Kind: Program, Daemon: daemon.Some()}
	}
	return Caller{}
}
