package oleaph

import (
	wit "go.bytecodealliance.org/pkg/wit/types"

	keys "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_keys"
)

// imports is every function of the database. Each app imports them all, used or not: a function that is
// imported moves the numbers of all others, and apps share the standard library only where its code,
// numbers and all, is the same. The linker drops what no code that runs refers to: oleaphInit does.
var (
	imports = [...]any{
		keys.Get, keys.Put, keys.PutExpiring, keys.Take, keys.Add, keys.Entries, keys.EntriesBack,
		keys.RemoveEntries, keys.EntriesPacked, keys.GetPacked, keys.PutPacked,
	}
	imported *[len(imports)]any
)

var host database = shard{}

// shard is the database that the call runs in.
type shard struct{}

func allowed[T any](result wit.Result[T, keys.Refusal]) T {
	if result.IsErr() {
		switch result.Err() {
		case keys.Refusal_ReadOnly:
			refuse(readOnly)
		case keys.Refusal_NotAnInteger:
			refuse(notAnInteger)
		case keys.Refusal_Overflow:
			refuse(overflow)
		default:
			refuse("the call did not declare the key")
		}
	}
	return result.Ok()
}

func (shard) get(key []byte) ([]byte, bool) {
	held := allowed(keys.Get(key))
	if held.IsNone() {
		return nil, false
	}
	return held.Some(), true
}

func (shard) put(key, value []byte) { allowed(keys.Put(key, value)) }

func (shard) take(key []byte) bool { return allowed(keys.Take(key)).IsSome() }

func (shard) add(key []byte, by int64) int64 { return allowed(keys.Add(key, uint64(by))) }

func (shard) entries(start, end []byte, limit uint32) []entry {
	to := wit.None[[]byte]()
	if end != nil {
		to = wit.Some(end)
	}
	found := allowed(keys.Entries(start, to, limit))
	entries := make([]entry, len(found))
	for i, e := range found {
		entries[i] = entry{key: e.F0, value: e.F1}
	}
	return entries
}
