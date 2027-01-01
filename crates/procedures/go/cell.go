package oleaph

import (
	"fmt"
	"reflect"
	"time"

	"github.com/perforate-org/oleaph-go/internal/formats"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Cell is one value, or none.
type Cell[V any] struct {
	scope Scope
	held  held[V]
}

// NewCell declares the cell name. Declare it once, in a variable of the package. It holds what a value
// of a [Map] may be, and is written whole each time, so it suits what is small: 64 KiB at most, as a
// guide.
//
//	var settings = oleaph.NewCell[Settings]("settings")
func NewCell[V any](name string) Cell[V] { return cellIn[V](scopeNamed(name)) }

func cellIn[V any](s Scope) Cell[V] { return Cell[V]{s, heldAs[V]()} }

// Of is the cell for key: there is one for each.
func (c Cell[V]) Of[P Part](key P) Cell[V] { return Cell[V]{scopeOf(c.scope, key), c.held} }

// InPlot is the cell in the plot: all that lies in one plot lies on one shard.
func (c Cell[V]) InPlot[P any](plot P) Cell[V] { return Cell[V]{c.scope.in(plot), c.held} }

// Get is the value it holds, and whether it holds one.
func (c Cell[V]) Get() (V, bool) { return c.held.get(c.scope.keys(layout.ACell)) }

// Set has it hold value.
func (c Cell[V]) Set(value V, options ...PutOption) {
	c.held.put(c.scope.keys(layout.ACell), value, options)
}

// Delete has it hold nothing, and says whether it held a value.
func (c Cell[V]) Delete() bool {
	_, had := host.DB.Take(c.scope.keys(layout.ACell))
	return had
}

// Counter is a [Cell] of an integer that is added to, zero at first.
type Counter struct{ scope Scope }

// NewCounter declares the counter name. Declare it once, in a variable of the package.
//
//	var views = oleaph.NewCounter("views")
//
//	views.Of(page).Add(1)
func NewCounter(name string) Counter { return Counter{scopeNamed(name)} }

// Of is the counter for key: there is one for each.
func (c Counter) Of[P Part](key P) Counter { return Counter{scopeOf(c.scope, key)} }

// InPlot is the counter in the plot: all that lies in one plot lies on one shard.
func (c Counter) InPlot[P any](plot P) Counter { return Counter{c.scope.in(plot)} }

// Get is what it stands at.
func (c Counter) Get() int64 {
	at, _ := heldAs[int64]().get(c.scope.keys(layout.ACell))
	return at
}

// Add adds by, which may be negative, and returns the sum.
func (c Counter) Add(by int64) int64 { return host.DB.Add(c.scope.keys(layout.ACell), by) }

// Reset has it stand at zero again.
func (c Counter) Reset() { host.DB.Take(c.scope.keys(layout.ACell)) }

// PutOption says how a value is put.
type PutOption func(millis *uint64)

// ExpiresIn has the value be there for so long, and no longer: a session, say. It panics if d is not
// above zero.
func ExpiresIn(d time.Duration) PutOption {
	return func(millis *uint64) { *millis = millisOf(d) }
}

// millisOf is d in milliseconds, a part of one taken for a whole.
func millisOf(d time.Duration) uint64 {
	if d <= 0 {
		panic(fmt.Sprintf("oleaph: %v is no time that something lasts", d))
	}
	return uint64((d-1)/time.Millisecond) + 1
}

// held reads and writes values of type V under a key.
type held[V any] struct{ layout.Value }

func heldAs[V any]() held[V] { return held[V]{layout.ValueOf(reflect.TypeFor[V]())} }

func (h held[V]) get(key []byte) (value V, ok bool) {
	kept, ok := host.DB.Get(key)
	if ok {
		value = h.taken(key, kept)
	}
	return value, ok
}

func (h held[V]) put(key []byte, value V, options []PutOption) (had bool) {
	millis := uint64(host.Lasts)
	for _, option := range options {
		option(&millis)
	}
	return host.DB.Put(key, h.kept(key, value), millis)
}

// kept is what key, which is of a map or a cell, holds of value: it says which format that is in.
func (h held[V]) kept(key []byte, value V) []byte {
	of, _ := formats.Of(key)
	if of == nil {
		return layout.Mark(layout.FirstFormat, h.bytes(value))
	}
	held, err := of.Write(reflect.ValueOf(&value).Elem(), formats.Writing())
	if err != nil {
		host.Refuse(fmt.Sprintf("cannot keep a %v: %v", reflect.TypeFor[V](), err))
	}
	return held
}

// taken is the value of which key holds what [held.kept] made.
func (h held[V]) taken(key, held []byte) V {
	of, _ := formats.Of(key)
	if of == nil {
		format, laid, err := layout.Unmark(held)
		if err != nil || format != layout.FirstFormat {
			host.Refuse(fmt.Sprintf("the value at %q is in a format that the app does not know", key))
		}
		return h.read(key, laid)
	}
	value, err := of.Read(held)
	if err != nil {
		host.Refuse(fmt.Sprintf("the value at %q is not a %v: %v", key, reflect.TypeFor[V](), err))
	}
	return asOf[V](value)
}

// bytes is value as it is laid out.
func (h held[V]) bytes(value V) []byte {
	kept, err := h.Put(reflect.ValueOf(&value).Elem())
	if err != nil {
		host.Refuse(fmt.Sprintf("cannot keep a %v: %v", reflect.TypeFor[V](), err))
	}
	return kept
}

// read is the value that is laid out as kept, which lies at key.
func (h held[V]) read(key, kept []byte) (value V) {
	if err := h.Take(kept, reflect.ValueOf(&value).Elem()); err != nil {
		host.Refuse(fmt.Sprintf("the value at %q is not a %v: %v", key, reflect.TypeFor[V](), err))
	}
	return value
}

// asOf is what v holds, a V: nil, if V is an interface and v holds none.
func asOf[V any](v reflect.Value) V {
	held, _ := v.Interface().(V)
	return held
}
