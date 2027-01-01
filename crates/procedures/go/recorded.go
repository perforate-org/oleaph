package oleaph

import (
	"fmt"
	"reflect"

	"github.com/perforate-org/oleaph-go/internal/formats"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
	"github.com/perforate-org/oleaph-go/internal/records"
)

// recorded is the records of a journal or a queue, each a V.
type recorded[V any] struct {
	records.Records
	held held[V]
	// of is what changed of them, or nil, and at what their pages' keys begin with.
	of *formats.Kept
	at []byte
}

func recordedAt[V any](prefix []byte, as held[V]) recorded[V] {
	of, _ := formats.Of(prefix)
	r := recorded[V]{held: as, of: of, at: prefix}
	r.Records = records.Under(prefix, r)
	return r
}

// At is the format of what is written as the app writes the one given.
func (r recorded[V]) At(writing uint32) uint32 {
	if r.of == nil {
		return layout.FirstFormat
	}
	return r.of.At(writing)
}

// Anew is a record that is in a format, in another.
func (r recorded[V]) Anew(held []byte, from, to uint32) ([]byte, error) {
	if r.of == nil {
		return nil, fmt.Errorf("the app knows no format %d of it", from)
	}
	return r.of.Anew(held, from, to)
}

// format is the one that the app is to write them in.
func (r recorded[V]) format() uint32 {
	if r.of == nil {
		return layout.FirstFormat
	}
	return r.of.At(formats.Writing())
}

// laid is values as records of the format.
func (r recorded[V]) laid(values []V, format uint32) [][]byte {
	laid := make([][]byte, len(values))
	for i := range values {
		if r.of == nil {
			laid[i] = r.held.bytes(values[i])
			continue
		}
		var err error
		if laid[i], err = r.of.Lay(reflect.ValueOf(&values[i]).Elem(), format); err != nil {
			host.Refuse(fmt.Sprintf("cannot keep a %v: %v", reflect.TypeFor[V](), err))
		}
	}
	return laid
}

// value is the one that the record is.
func (r recorded[V]) value(one records.Record) V {
	if r.of == nil && one.Format == layout.FirstFormat {
		return r.held.read(r.at, one.Bytes)
	}
	return r.held.taken(r.at, layout.Mark(one.Format, one.Bytes))
}

// recordsOf is what migrations of a journal or a queue are of, whose pages' keys begin with prefix.
func recordsOf[V any](prefix []byte, as held[V]) *formats.Data {
	data := dataOf[V](prefix)
	data.Pages = func(prefix []byte, slot int64, writing uint32) {
		recordedAt(prefix, as).Rewrite(slot, writing)
	}
	return data
}
