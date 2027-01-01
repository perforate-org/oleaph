package oleaph

import (
	"bytes"
	"fmt"
	"iter"
	"math"
	"reflect"
	"slices"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Map is entries of the database: a value for each key, in the order of the keys.
type Map[K, V any] struct {
	prefix []byte
	key    layout.Key
	held   held[V]
}

// NewMap declares the map name. Declare it once, in a variable of the package: the build fails if K
// or V cannot be kept.
//
// A key is a string, an integer, a bool or a []byte, or a struct of those, which sorts by its first
// field, then by its second, and so on. A value is anything that [encoding/json/v2] takes.
func NewMap[K, V any](name string) Map[K, V] {
	return mapUnder[K, V](layout.PutDelimited(nil, name))
}

func mapUnder[K, V any](prefix []byte) Map[K, V] {
	return Map[K, V]{prefix, layout.KeyOf(reflect.TypeFor[K]()), heldAs[V]()}
}

// InPlot is the map in the plot: all that lies in one plot lies on one shard.
func (m Map[K, V]) InPlot[P any](plot P) Map[K, V] {
	m.prefix = plotted(m.prefix, plot)
	return m
}

// Get is the value at key, and whether there is one.
func (m Map[K, V]) Get(key K) (V, bool) { return m.held.get(m.at(key)) }

// Put sets the value at key.
func (m Map[K, V]) Put(key K, value V, options ...PutOption) { m.held.put(m.at(key), value, options) }

// Delete removes the value at key, and says whether there was one.
func (m Map[K, V]) Delete(key K) bool {
	_, had := host.DB.Take(m.at(key))
	return had
}

// All is every entry, in the order of the keys.
func (m Map[K, V]) All() iter.Seq2[K, V] { return m.entries(m.all(), host.Ascending) }

// Backward is every entry, the last key first.
func (m Map[K, V]) Backward() iter.Seq2[K, V] { return m.entries(m.all(), host.Descending) }

// From is the entries from key on, in the order of the keys.
func (m Map[K, V]) From(key K) iter.Seq2[K, V] {
	return m.entries(span{m.at(key), pastPrefix(m.prefix)}, host.Ascending)
}

// Before is the entries before key, the last key first.
func (m Map[K, V]) Before(key K) iter.Seq2[K, V] {
	return m.entries(span{m.prefix, m.at(key)}, host.Descending)
}

// Under is the entries whose key begins with first, in order: for a key that is a struct, those with
// that first field. It panics if first is not of the type that a key begins with.
func (m Map[K, V]) Under[P any](first P) iter.Seq2[K, V] {
	return m.entries(m.under(first), host.Ascending)
}

// Clear removes every entry, and returns how many there were.
func (m Map[K, V]) Clear() int { return m.all().remove() }

// ClearUnder removes the entries that [Map.Under] gives, and returns how many there were.
func (m Map[K, V]) ClearUnder[P any](first P) int { return m.under(first).remove() }

// Add adds by to the integer at key, zero if there is none, and returns the sum.
func Add[K any, V ~int | ~int64](m Map[K, V], key K, by V) V {
	return V(host.DB.Add(m.at(key), int64(by)))
}

// at is where the value of key is kept.
func (m Map[K, V]) at(key K) []byte {
	return m.key.Put(slices.Clip(m.prefix), reflect.ValueOf(&key).Elem())
}

// A span is the keys from start up to end.
type span struct{ start, end []byte }

func (s span) remove() int { return int(host.DB.Remove(s.start, s.end, math.MaxUint32)) }

func (m Map[K, V]) all() span { return span{m.prefix, pastPrefix(m.prefix)} }

func (m Map[K, V]) under[P any](first P) span {
	begins := reflect.TypeFor[P]()
	if key := reflect.TypeFor[K](); key.Kind() != reflect.Struct || key.Field(0).Type != begins {
		panic(fmt.Sprintf("oleaph: a key of type %v does not begin with a %v", key, begins))
	}
	prefix := layout.KeyOf(begins).Put(slices.Clip(m.prefix), reflect.ValueOf(&first).Elem())
	return span{prefix, pastPrefix(prefix)}
}

// How many entries are read at a time: few at first, as many a loop ends soon, then twice as many
// each time.
const (
	firstPage = 8
	mostPage  = 256
)

func (m Map[K, V]) entries(s span, order host.Order) iter.Seq2[K, V] {
	return func(yield func(K, V) bool) {
		for s, size := s, uint32(firstPage); ; size = min(2*size, mostPage) {
			page := host.DB.Entries(s.start, s.end, size, order)
			for _, e := range page {
				if !yield(m.keyOf(e.Key), m.held.taken(e.Key, e.Value)) {
					return
				}
			}
			if uint32(len(page)) < size {
				return
			}
			if last := page[size-1].Key; order == host.Descending {
				s.end = last
			} else {
				s.start = append(slices.Clip(last), 0)
			}
		}
	}
}

// keyOf is the key of what is kept at.
func (m Map[K, V]) keyOf(at []byte) (key K) {
	rest, ok := m.key.Take(at[len(m.prefix):], reflect.ValueOf(&key).Elem())
	if !ok || len(rest) != 0 {
		host.Refuse(fmt.Sprintf("the key %q is not a %v", at, reflect.TypeFor[K]()))
	}
	return key
}

// pastPrefix is the first key past all that begin with prefix: nil if there is none.
func pastPrefix(prefix []byte) []byte {
	past := bytes.Clone(prefix)
	for i := len(past) - 1; i >= 0; i-- {
		if past[i]++; past[i] != 0 {
			return past[:i+1]
		}
	}
	return nil
}
