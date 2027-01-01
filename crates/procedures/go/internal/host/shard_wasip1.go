package host

import (
	"maps"
	"slices"
	"time"
	_ "unsafe" // for go:linkname

	wit "go.bytecodealliance.org/pkg/wit/types"

	callers "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_caller"
	channels "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_channels"
	formats "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_formats"
	gql "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_gql"
	keys "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_keys"
	objects "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_objects"
	outcalls "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_outcalls"
	search "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_search"
	vouched "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_words"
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
		gql.Query, search.Find, formats.Writing,
		objects.Create, objects.Head, objects.Read, objects.Put, objects.Delete, objects.List,
		objects.Vouch, objects.Revoke, objects.Open, objects.Close, vouched.Give, vouched.Withdraw,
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

func (shard) Ask(frame []byte, eyes Eyes) ([]byte, error) {
	answer := gql.Query(frame, uint8(eyes))
	if answer.IsErr() {
		failure := answer.Err()
		return nil, &GraphError{graphCodes[failure.Code], failure.Message}
	}
	return answer.Ok(), nil
}

func (shard) Search(query string, start, end []byte, limit uint32) []Hit {
	found := search.Find(query, start, upTo(end), limit)
	if found.IsErr() {
		switch found.Err() {
		case search.Refusal_Writing:
			Refuse(SearchWrites)
		case search.Refusal_Unindexed:
			Refuse(Unindexed)
		default:
			Refuse("the call did not declare the keys")
		}
	}
	hits := make([]Hit, len(found.Ok()))
	for i, h := range found.Ok() {
		hits[i] = Hit(h)
	}
	return hits
}

func (shard) Writing() (format uint32, older bool) {
	if writing := formats.Writing(); writing.IsSome() {
		return writing.Some(), true
	}
	return 0, false
}

// faultOf is what the host said of an operation, and what it answered.
func faultOf[T any](result wit.Result[T, objects.Fault]) (T, Fault) {
	if result.IsErr() {
		var none T
		return none, Fault(result.Err()) + 1
	}
	return result.Ok(), Done
}

func objectOf(told objects.Object) Object {
	object := Object{told.Size, told.ContentType, told.Etag, map[string]string{}, told.Created}
	for _, field := range told.Metadata {
		object.Metadata[field.F0] = field.F1
	}
	return object
}

func (shard) GiveWord(word Word) ([]byte, Ungiven) {
	given := vouched.Give(vouched.Word{
		Audience: word.Audience, Person: word.Person, Key: word.Key, Until: word.Until,
	})
	if given.IsErr() {
		return nil, Ungiven(given.Err()) + 1
	}
	return given.Ok(), Given
}

func (shard) WithdrawWord(name []byte) (bool, Ungiven) {
	stood := vouched.Withdraw(name)
	if stood.IsErr() {
		return false, Ungiven(stood.Err()) + 1
	}
	return stood.Ok(), Given
}

func (shard) CreateBucket(bucket string) Fault {
	_, fault := faultOf(objects.Create(bucket))
	return fault
}

func (shard) HeadObject(bucket, key string) (Object, Fault) {
	told, fault := faultOf(objects.Head(bucket, key))
	return objectOf(told), fault
}

func (shard) ReadObject(bucket, key string) ([]byte, Fault) {
	return faultOf(objects.Read(bucket, key))
}

func (shard) PutObject(bucket, key string, upload Upload, when When) (Object, Fault) {
	asked := objects.Upload{Body: upload.Body, ContentType: upload.ContentType}
	for _, name := range slices.Sorted(maps.Keys(upload.Metadata)) {
		asked.Metadata = append(asked.Metadata, wit.Tuple2[string, string]{F0: name, F1: upload.Metadata[name]})
	}
	told, fault := faultOf(objects.Put(bucket, key, asked, uint8(when)))
	return objectOf(told), fault
}

func (shard) DeleteObject(bucket, key string) Fault {
	_, fault := faultOf(objects.Delete(bucket, key))
	return fault
}

func (shard) ListObjects(bucket, prefix, after string, limit uint32) ([]NamedObject, Fault) {
	told, fault := faultOf(objects.List(bucket, prefix, after, limit))
	listed := make([]NamedObject, len(told))
	for i, one := range told {
		listed[i] = NamedObject{one.F0, objectOf(one.F1)}
	}
	return listed, fault
}

func (shard) Vouch(bucket string, id []byte, voucher Voucher) Fault {
	holder := objects.MakeHolderBearer()
	if voucher.Holder != "" {
		holder = objects.MakeHolderPrincipal(voucher.Holder.Bytes())
	}
	_, fault := faultOf(objects.Vouch(bucket, id, objects.Voucher{
		Prefix: voucher.Prefix, Access: uint8(voucher.Access), Until: voucher.Until, Holder: holder,
	}))
	return fault
}

func (shard) Revoke(bucket string, id []byte) Fault {
	_, fault := faultOf(objects.Revoke(bucket, id))
	return fault
}

func (shard) OpenObject(bucket, key string, until uint64) Fault {
	_, fault := faultOf(objects.Open(bucket, key, until))
	return fault
}

func (shard) CloseObject(bucket, key string) Fault {
	_, fault := faultOf(objects.Close(bucket, key))
	return fault
}
