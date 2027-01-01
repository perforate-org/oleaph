package query

import (
	"math/big"
	"net/netip"
	"reflect"
	"strings"
	"sync"
	"time"

	"github.com/perforate-org/oleaph-go/internal/layout"
)

// field is one of a struct, and what a query calls it.
type field struct {
	name  string
	index []int
}

var known sync.Map // of []field, by the reflect.Type.

// fieldsOf is the fields of a struct, with those of the structs that it embeds.
func fieldsOf(t reflect.Type) []field {
	if fields, ok := known.Load(t); ok {
		return fields.([]field)
	}
	var fields []field
	for i := range t.NumField() {
		f := t.Field(i)
		if f.Anonymous && f.Type.Kind() == reflect.Struct && f.Tag.Get("json") == "" && !isValue(f.Type) {
			for _, in := range fieldsOf(f.Type) {
				fields = append(fields, field{in.name, append([]int{i}, in.index...)})
			}
		} else if name := layout.NameOf(f); name != "" {
			fields = append(fields, field{name, []int{i}})
		}
	}
	known.Store(t, fields)
	return fields
}

// place is which of names the field is: the same, or else one that differs only in case and in
// underscores. It is -1 if there is none.
func (f field) place(names []string) int {
	near := -1
	for i, name := range names {
		if name == f.name {
			return i
		}
		if near < 0 && strings.EqualFold(plain(name), plain(f.name)) {
			near = i
		}
	}
	return near
}

func plain(name string) string { return strings.ReplaceAll(name, "_", "") }

var uuidType = reflect.TypeFor[UUID]()

// values is the structs that are a value, and not a record of their fields.
var values = map[reflect.Type]bool{
	reflect.TypeFor[time.Time]():     true,
	reflect.TypeFor[Date]():          true,
	reflect.TypeFor[TimeOfDay]():     true,
	reflect.TypeFor[LocalDateTime](): true,
	reflect.TypeFor[ZonedTime]():     true,
	reflect.TypeFor[ZonedDateTime](): true,
	reflect.TypeFor[Interval]():      true,
	reflect.TypeFor[big.Int]():       true,
	reflect.TypeFor[netip.Addr]():    true,
	reflect.TypeFor[netip.Prefix]():  true,
	reflect.TypeFor[Node]():          true,
	reflect.TypeFor[Edge]():          true,
	reflect.TypeFor[Path]():          true,
}

func isValue(t reflect.Type) bool { return values[t] }
