package oleaph

import (
	"bytes"
	"fmt"
	"iter"
	"reflect"
	"slices"
)

// Map is entries of the database: a value for each key, in the order of the keys.
type Map[K, V any] struct {
	prefix []byte
	key    keyLayout
	value  valueLayout
}

// NewMap declares the map name. Declare it once, in a variable of the package: the build fails if K
// or V cannot be kept.
//
// A key is a string, an integer, a bool or a []byte, or a struct of those, which sorts by its first
// field, then by its second, and so on. A value is anything that [encoding/json/v2] takes.
func NewMap[K, V any](name string) Map[K, V] {
	return Map[K, V]{
		prefix: putDelimited(nil, name),
		key:    layoutOfKey(reflect.TypeFor[K]()),
		value:  layoutOfValue(reflect.TypeFor[V]()),
	}
}

// Get is the value at key, and whether there is one.
func (m Map[K, V]) Get(key K) (value V, ok bool) {
	at := m.at(key)
	held, ok := host.get(at)
	if ok {
		value = m.read(at, held)
	}
	return value, ok
}

// Put sets the value at key.
func (m Map[K, V]) Put(key K, value V) {
	held, err := m.value.put(reflect.ValueOf(&value).Elem())
	if err != nil {
		refuse(fmt.Sprintf("cannot keep a %v: %v", reflect.TypeFor[V](), err))
	}
	host.put(m.at(key), held)
}

// Delete removes the value at key, and says whether there was one.
func (m Map[K, V]) Delete(key K) bool { return host.take(m.at(key)) }

// All is every entry, in the order of the keys.
func (m Map[K, V]) All() iter.Seq2[K, V] { return m.within(m.prefix) }

// Under is the entries whose key begins with first, in order: for a key that is a struct, those with
// that first field. It panics if first is not of the type that a key begins with.
func (m Map[K, V]) Under[P any](first P) iter.Seq2[K, V] {
	begins := reflect.TypeFor[P]()
	if key := reflect.TypeFor[K](); key.Kind() != reflect.Struct || key.Field(0).Type != begins {
		panic(fmt.Sprintf("oleaph: a key of type %v does not begin with a %v", key, begins))
	}
	return m.within(layoutOfKey(begins).put(slices.Clone(m.prefix), reflect.ValueOf(&first).Elem()))
}

// Add adds by to the integer at key, zero if there is none, and returns the sum.
func Add[K any, V ~int | ~int64](m Map[K, V], key K, by V) V {
	return V(host.add(m.at(key), int64(by)))
}

// pageSize is how many entries are read at a time.
const pageSize = 100

// within is the entries whose key begins with prefix.
func (m Map[K, V]) within(prefix []byte) iter.Seq2[K, V] {
	return func(yield func(K, V) bool) {
		start, end := prefix, pastPrefix(prefix)
		for {
			page := host.entries(start, end, pageSize)
			for _, held := range page {
				var key K
				rest, ok := m.key.take(held.key[len(m.prefix):], reflect.ValueOf(&key).Elem())
				if !ok || len(rest) != 0 {
					refuse(fmt.Sprintf("the key %q is not a %v", held.key, reflect.TypeFor[K]()))
				}
				if !yield(key, m.read(held.key, held.value)) {
					return
				}
			}
			if len(page) < pageSize {
				return
			}
			start = append(bytes.Clone(page[pageSize-1].key), 0)
		}
	}
}

// at is where the value of key is kept.
func (m Map[K, V]) at(key K) []byte {
	return m.key.put(slices.Clone(m.prefix), reflect.ValueOf(&key).Elem())
}

func (m Map[K, V]) read(at, held []byte) (value V) {
	if err := m.value.take(held, reflect.ValueOf(&value).Elem()); err != nil {
		refuse(fmt.Sprintf("the value at %q is not a %v: %v", at, reflect.TypeFor[V](), err))
	}
	return value
}

// pastPrefix is the first key past all that begin with prefix, which begins with a name: nil if there
// is none.
func pastPrefix(prefix []byte) []byte {
	past := bytes.Clone(prefix)
	for i := len(past) - 1; i >= 0; i-- {
		if past[i]++; past[i] != 0 {
			return past[:i+1]
		}
	}
	return nil
}

// entry is a key and what it holds, as the database keeps them.
type entry struct{ key, value []byte }

// database is what a call reads and writes. It panics with a [*Refused] where it refuses.
type database interface {
	get(key []byte) ([]byte, bool)
	put(key, value []byte)
	take(key []byte) bool
	add(key []byte, by int64) int64
	// entries is the first limit entries from start up to end, or to the last if end is nil.
	entries(start, end []byte, limit uint32) []entry
}
