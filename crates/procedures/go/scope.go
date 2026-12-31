package oleaph

import (
	"fmt"
	"reflect"
	"slices"
	"strconv"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Part is what something may be split by, one for each: text, integers and bytes.
type Part interface {
	~string | ~[]byte |
		~int | ~int8 | ~int16 | ~int32 | ~int64 |
		~uint | ~uint8 | ~uint16 | ~uint32 | ~uint64
}

// Scope is where a type of your own keeps its data: a place apart from every other's, for the parts
// that it is made of. [NewType] hands it one. Two parts of one scope need names of their own if they
// are of the same type.
type Scope struct{ path []byte }

// What the first byte of a key in a scope is, and of one in a plot: no name begins with either.
const (
	inScope = 0xfe
	inPlot  = 0xff
)

// step says what a step of a scope's path is.
type step byte

const (
	stepName step = iota + 1
	stepText
	stepInteger
	stepBytes
	stepKind
)

// structure is what keys are of: the byte that follows their scope.
type structure byte

const (
	aMap structure = iota + 0x10
	aSet
	aCell
	aVolume
	aJournal
	aQueue
	aLimit
)

func scopeNamed(name string) Scope { return Scope{[]byte{inScope}}.Scope(name) }

// Scope is the scope name within this one, for a type of yours that is a part of another.
func (s Scope) Scope(name string) Scope { return s.further(stepName, []byte(name)) }

// Map is the map name of the scope.
func (s Scope) Map[K, V any](name string) Map[K, V] { return mapUnder[K, V](s.Scope(name).keys(aMap)) }

// Set is the set name of the scope.
func (s Scope) Set[T any](name string) Set[T] { return setIn[T](s.Scope(name)) }

// Cell is the cell name of the scope.
func (s Scope) Cell[V any](name string) Cell[V] { return cellIn[V](s.Scope(name)) }

// Counter is the counter name of the scope.
func (s Scope) Counter(name string) Counter { return Counter{s.Scope(name)} }

// Journal is the journal name of the scope.
func (s Scope) Journal[V any](name string, options ...JournalOption) Journal[V] {
	return journalIn[V](s.Scope(name), options)
}

// Queue is the queue name of the scope.
func (s Scope) Queue[V any](name string) Queue[V] { return queueIn[V](s.Scope(name)) }

// Limit is the limit name of the scope: see [NewLimit].
func (s Scope) Limit(name string, times int, per time.Duration) Limit {
	return limitIn(s.Scope(name), times, per)
}

// Volume is the volume name of the scope.
func (s Scope) Volume(name string) Volume { return Volume{s.Scope(name)} }

// of is the scope for key.
func (s Scope) of(key reflect.Value) Scope {
	switch {
	case key.Kind() == reflect.String:
		if err := layout.Text(key.String()); err != nil {
			host.Refuse(fmt.Sprintf("cannot split by %q: %v", key, err))
		}
		return s.further(stepText, []byte(key.String()))
	case key.CanInt():
		return s.further(stepInteger, strconv.AppendInt(nil, key.Int(), 10))
	case key.CanUint():
		return s.further(stepInteger, strconv.AppendUint(nil, key.Uint(), 10))
	default:
		return s.further(stepBytes, key.Bytes())
	}
}

// in is the scope in the plot.
func (s Scope) in[P any](plot P) Scope { return Scope{plotted(s.path, plot)} }

func (s Scope) further(as step, name []byte) Scope {
	return Scope{layout.PutDelimited(append(slices.Clip(s.path), byte(as)), name)}
}

// keys is what the keys of the structure over the scope begin with.
func (s Scope) keys(of structure) []byte { return append(slices.Clip(s.path), byte(of)) }

// scopeOf is s for key.
func scopeOf[P Part](s Scope, key P) Scope { return s.of(reflect.ValueOf(key)) }

// plotted is prefix in the plot.
func plotted[P any](prefix []byte, plot P) []byte {
	key := layout.KeyOf(reflect.TypeFor[P]()).Put(nil, reflect.ValueOf(&plot).Elem())
	return append(layout.PutDelimited([]byte{inPlot}, key), prefix...)
}

// Type is a type of data of your own, made of maps, sets and the others: what [NewType] defines.
type Type[T any] struct {
	kind string
	make func(Scope) T
}

// NewType defines a type of data that make makes in the scope it is given, which is its own:
//
//	type Ranking struct {
//		scores oleaph.Map[string, int64]
//		order  oleaph.Set[place]
//	}
//
//	var rankings = oleaph.NewType("ranking", func(s oleaph.Scope) Ranking {
//		return Ranking{s.Map[string, int64]("scores"), s.Set[place]("order")}
//	})
//
//	var game = rankings.Named("game")
//
// Then game.Of(room) is the ranking of one room. Types of different kinds share no data, whatever the
// names: change kind when the parts come to mean something else.
func NewType[T any](kind string, make func(Scope) T) Type[T] {
	made := Type[T]{kind, make}
	// What cannot be kept fails the build here.
	made.In(scopeNamed(""))
	return made
}

// Named is the data of the type with the name.
func (t Type[T]) Named(name string) Named[T] { return Named[T]{t, scopeNamed(name)} }

// In is the data of the type that is a part of another, in a [Scope.Scope] of that.
func (t Type[T]) In(s Scope) T { return t.make(s.further(stepKind, []byte(t.kind))) }

// Named is data of a type of your own, by name: one, or one for each key.
type Named[T any] struct {
	of    Type[T]
	scope Scope
}

// One is the data of the name itself, for what is not split by any key.
func (n Named[T]) One() T { return n.of.In(n.scope) }

// Of is the data for key.
func (n Named[T]) Of[P Part](key P) T { return n.of.In(scopeOf(n.scope, key)) }

// InPlot is the data in the plot: all that lies in one plot lies on one shard.
func (n Named[T]) InPlot[P any](plot P) T { return n.of.In(n.scope.in(plot)) }
