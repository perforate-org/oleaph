package oleaph

import (
	"fmt"
	"reflect"

	"github.com/perforate-org/oleaph-go/internal/formats"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Migrations is what changed in the data of an app that is installed, by numbers from 2 on: what every
// migration has forever, so one that is done with stays, as [Settled].
type Migrations map[int]Migration

// Migration is one of an app's: what [Change], [Each], [EachCell], [Once] and [Settled] make.
type Migration struct{ is formats.Migration }

// Data is what keeps values that a migration may be of: a [Map], or a [Cell].
type Data interface{ data() *formats.Data }

func (m Map[K, V]) data() *formats.Data { return dataOf[V](m.prefix) }

func (c Cell[V]) data() *formats.Data { return dataOf[V](c.scope.keys(layout.ACell)) }

func dataOf[V any](prefix []byte) *formats.Data {
	at, err := layout.Locate(prefix)
	if err != nil {
		panic("oleaph: " + err.Error())
	}
	return &formats.Data{Prefix: at.Key, Holds: reflect.TypeFor[V]()}
}

// Migrate says what changed in the app's data. Call it once, in main.
//
//	type UserV1 struct{ First, Last string }
//	type User struct{ Name string }
//
//	var users = oleaph.NewMap[string, User]("users")
//
//	func main() {
//		oleaph.Migrate(oleaph.Migrations{
//			2: oleaph.Change(users,
//				func(u UserV1) User { return User{u.First + " " + u.Last} },
//				func(u User) UserV1 { return UserV1{First: u.Name} }),
//			3: oleaph.Each(orders, func(id string, o Order, _ oleaph.Place) { byBuyer.Add(purchase{o.Buyer, id}) }),
//			4: oleaph.Once(func() { stock.Put("coffee", 100) }),
//		})
//
// The app reads and writes the newest format alone. The database makes the migrations while the app runs,
// a few values at a time and on each shard for itself, once the version that knows them runs for everyone.
//
// Each is of the map wherever its [Type] keeps one: in every plot, and for every key that Of was given.
func Migrate(all Migrations) {
	each := make(map[int]formats.Migration, len(all))
	for number, m := range all {
		each[number] = m.is
	}
	formats.Declare(each)
}

// Change gives the values of a map or a cell another type: up makes a new value of an old one, which it
// does as an old one is read, until each is rewritten.
//
// While the version of the app from before may run, down makes an old value of each new one that is
// written, so that it can read them. If down is nil, that version cannot run once this one does.
func Change[Before, After any](of Data, up func(Before) After, down func(After) Before) Migration {
	change := &formats.Change{
		Before: reflect.TypeFor[Before](), After: reflect.TypeFor[After](), Up: over(up),
	}
	if down != nil {
		change.Down = over(down)
	}
	return Migration{formats.Migration{Of: of.data(), Change: change}}
}

// over is do with values whose type only it knows.
func over[A, B any](do func(A) B) func(reflect.Value) reflect.Value {
	return func(v reflect.Value) reflect.Value {
		made := do(asOf[A](v))
		return reflect.ValueOf(&made).Elem()
	}
}

// Each does visit for each value of the map that is there and that no version of the app wrote which
// knows this migration.
//
// It runs on the shard that keeps the value, and writes only what is kept there too: what is in the same
// plot always is. Where it panics, the value stays as it is, and the migration goes on once another
// version of the app is there.
func Each[K, V any](of Map[K, V], visit func(key K, value V, at Place)) Migration {
	data := of.data()
	of.prefix = data.Prefix
	return Migration{formats.Migration{Of: data, Visit: func(at layout.Located, v reflect.Value) {
		visit(of.keyOf(at.Key), asOf[V](v), Place{at})
	}}}
}

// EachCell is [Each] for a cell: one that Of splits has a value for each key.
func EachCell[V any](of Cell[V], visit func(value V, at Place)) Migration {
	return Migration{formats.Migration{Of: of.data(), Visit: func(at layout.Located, v reflect.Value) {
		visit(asOf[V](v), Place{at})
	}}}
}

// Once does run once for the space, on the shard that keeps the first of the app's keys, and before what
// a later migration does there.
func Once(run func()) Migration { return Migration{formats.Migration{Run: run}} }

// Settled is what is left of a migration once nothing from before it is: its code can go, and the number
// stays. It names what the migration was of, unless the app has that no more or it was [Once].
func Settled(of ...Data) Migration {
	if len(of) == 0 {
		return Migration{}
	}
	return Migration{formats.Migration{Of: of[0].data()}}
}

// Place is where a value lies that a migration visits.
type Place struct{ at layout.Located }

// Of is the keys that Of was given on the way to the map, in order: for a map of each room, which room's.
// Each is a string, an int64, a uint64 if it is too large for that, or a []byte.
func (p Place) Of() []any { return p.at.Parts }

// Plot is the plot that the value lies in, a P, and whether it lies in any: what is written there is on
// the same shard. It panics if the plot is no P.
func (p Place) Plot[P any]() (plot P, ok bool) {
	if p.at.Plot == nil {
		return plot, false
	}
	rest, ok := layout.KeyOf(reflect.TypeFor[P]()).Take(p.at.Plot, reflect.ValueOf(&plot).Elem())
	if !ok || len(rest) > 0 {
		host.Refuse(fmt.Sprintf("the plot %q is no %v", p.at.Plot, reflect.TypeFor[P]()))
	}
	return plot, true
}
