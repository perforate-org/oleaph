package host

import (
	"time"

	wit "go.bytecodealliance.org/pkg/wit/types"

	keys "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_keys"
)

// imports is every function of the database. Each app imports them all, used or not: a function that is
// imported moves the numbers of all others, and apps share the standard library only where its code,
// numbers and all, is the same. The linker drops what no code that runs refers to: Keep does.
var (
	imports = [...]any{
		keys.Get, keys.Put, keys.PutExpiring, keys.Take, keys.Add, keys.Entries, keys.EntriesBack,
		keys.RemoveEntries, keys.EntriesPacked, keys.GetPacked, keys.PutPacked,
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
func Begin() { began = uint64(time.Now().UnixMilli()) }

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
