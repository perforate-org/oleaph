// Package formats keeps the values of an app's maps whose format changed as the app ran: the app reads
// and writes the newest alone.
package formats

import (
	"encoding/binary"
	"encoding/hex"
	"errors"
	"fmt"
	"maps"
	"math"
	"reflect"
	"slices"
	"strconv"
	"strings"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
	"github.com/perforate-org/oleaph-go/internal/pages"
)

// The procedures that the database calls to migrate, which no one else may, and the card that tells it of
// the formats: `Formats` of oleaph-data reads that.
const (
	Rewriting = "oleaph:migrate"
	Once      = "oleaph:once"
	said      = "oleaph:migrations"
)

// Newest is what an app writes that is told of no older format to write.
const Newest = math.MaxUint32

// Data is what keeps values that may change.
type Data struct {
	// Prefix is what its keys begin with, in no plot and split by nothing.
	Prefix []byte
	// Holds is the type of its values: nil for a volume, whose bytes only the app knows.
	Holds reflect.Type
	// Pages has what a slot of its pages holds, whose keys begin with prefix, be as the app is to write
	// it that writes the format given. It is nil for what keeps each value under a key.
	Pages func(prefix []byte, slot int64, writing uint32)
}

// Migration is one of an app's.
type Migration struct {
	// Of is what it is of, unless Run is all that it does, or it is settled and of nothing.
	Of *Data
	// Change makes values of another type of those from before it.
	Change *Change
	// Visit does something with the value at a key, which lies there.
	Visit func(key []byte, at layout.Located, value reflect.Value)
	// Run does something once.
	Run func()
}

// Change makes a value of the type After of one of the type Before, and back, if Down is not nil. That of
// a volume has no types, and is given the volume.
type Change struct {
	Before, After reflect.Type
	Up, Down      func(reflect.Value) reflect.Value
}

// settled says that nothing is left from before the migration.
func (m Migration) settled() bool { return m.Change == nil && m.Visit == nil && m.Run == nil }

// step is a migration, and the format that it made.
type step struct {
	Migration
	format uint32
}

// Kept is the values of some data that changed.
type Kept struct {
	Data
	steps []step
}

var (
	kept = map[string]*Kept{}
	runs = map[uint32]func(){}
	// last is the number of the last migration, and past that up to which nothing is left of those of no
	// data.
	last, past uint32 = layout.FirstFormat, layout.FirstFormat
)

// Declare says what the migrations are of each number. It panics if there is something wrong with them.
func Declare(all map[int][]Migration) {
	if last != layout.FirstFormat {
		panic("oleaph: the app's migrations are declared already")
	}
	for range all {
		last++
		each, ok := all[int(last)]
		if !ok {
			panic(fmt.Sprintf("oleaph: there is no migration %d: they are numbered from 2 on, and each stays", last))
		}
		if !slices.ContainsFunc(each, func(m Migration) bool { return m.Run != nil || m.Of != nil }) {
			past = last
		}
		for _, m := range each {
			declare(m, last)
		}
	}
	for _, of := range kept {
		of.check()
	}
	if len(all) > 0 {
		calls.Declare(Rewriting, rewrite)
		calls.Declare(Once, runOnce)
		calls.Describe(calls.Card{Name: said, Description: say(), Access: host.Writes})
	}
}

// declare adds the migration, of the number that is its format.
func declare(m Migration, format uint32) {
	if m.Run != nil {
		runs[format] = m.Run
	}
	if m.Of == nil {
		return
	}
	of := kept[string(m.Of.Prefix)]
	if of == nil {
		of = &Kept{Data: *m.Of}
		kept[string(m.Of.Prefix)] = of
	}
	of.steps = append(of.steps, step{m, format})
}

// Runs is the numbers of the migrations that run once.
func Runs() []uint32 { return slices.Sorted(maps.Keys(runs)) }

// check panics unless each change begins with what the one before it made.
func (k *Kept) check() {
	for at := range k.steps {
		c := k.steps[at].Change
		if c != nil && k.Holds == nil && c.Before != nil {
			panic(fmt.Sprintf("oleaph: migration %d is of a volume: make it with ChangeVolume", k.steps[at].format))
		}
		if c != nil && c.After != k.typeAt(at) {
			panic(fmt.Sprintf("oleaph: migration %d makes a %v, and a %v is kept after it", k.steps[at].format, c.After, k.typeAt(at)))
		}
	}
}

// typeAt is the type of the values that the step at made, or that were there before any for -1.
func (k *Kept) typeAt(at int) reflect.Type {
	for _, later := range k.steps[at+1:] {
		if later.Change != nil {
			return later.Change.Before
		}
	}
	return k.Holds
}

// at is which step made what is written as the app writes format, or -1 for none.
func (k *Kept) at(format uint32) int {
	at := len(k.steps) - 1
	for at >= 0 && k.steps[at].format > format {
		at--
	}
	return at
}

// formatAt is the format that the step at made.
func (k *Kept) formatAt(at int) uint32 {
	if at < 0 {
		return layout.FirstFormat
	}
	return k.steps[at].format
}

// Of is the values that are at the key, if a migration is of them.
func Of(key []byte) (*Kept, layout.Located) {
	if len(kept) == 0 {
		return nil, layout.Located{}
	}
	at, err := layout.Locate(key)
	if err != nil {
		return nil, at
	}
	for prefix, of := range kept {
		if strings.HasPrefix(string(at.Key), prefix) {
			return of, at
		}
	}
	return nil, at
}

// Old says whether a migration is yet to be made of the value that is held.
func (k *Kept) Old(held []byte) bool {
	format, _, err := layout.Unmark(held)
	return err == nil && k.at(format) < len(k.steps)-1
}

// Since is the changes of what is in the format until now, the first one first.
func (k *Kept) Since(format uint32) ([]*Change, error) {
	at := k.at(format)
	later := k.steps[at+1:]
	if k.formatAt(at) != format || slices.ContainsFunc(later, func(s step) bool { return s.settled() }) {
		return nil, fmt.Errorf("the app knows no format %d of it", format)
	}
	var changes []*Change
	for _, s := range later {
		if s.Change != nil {
			changes = append(changes, s.Change)
		}
	}
	return changes, nil
}

// Read is the value that is held, as the app has it now.
func (k *Kept) Read(held []byte) (reflect.Value, error) {
	format, laid, err := layout.Unmark(held)
	if err != nil {
		return reflect.Value{}, err
	}
	return k.Take(laid, format)
}

// Take is the value that is laid in the format, as the app has it now.
func (k *Kept) Take(laid []byte, format uint32) (reflect.Value, error) {
	changes, err := k.Since(format)
	if err != nil {
		return reflect.Value{}, err
	}
	before := k.typeAt(k.at(format))
	value := reflect.New(before).Elem()
	if err := layout.ValueOf(before).Take(laid, value); err != nil {
		return reflect.Value{}, err
	}
	for _, c := range changes {
		value = c.Up(value)
	}
	return value, nil
}

// At is the format of what is written while the app is to write the one given.
func (k *Kept) At(writing uint32) uint32 { return k.formatAt(k.at(writing)) }

// Write is what holds the value while the app is to write the format.
func (k *Kept) Write(value reflect.Value, writing uint32) ([]byte, error) {
	laid, err := k.Lay(value, writing)
	return layout.Mark(k.At(writing), laid), err
}

// Lay is the bytes of the value, as they are while the app is to write the format.
func (k *Kept) Lay(value reflect.Value, writing uint32) ([]byte, error) {
	at := k.at(writing)
	for _, s := range slices.Backward(k.steps[at+1:]) {
		switch {
		case s.settled() || s.Change != nil && s.Change.Down == nil:
			return nil, fmt.Errorf("migration %d has no way back", s.format)
		case s.Change != nil:
			value = s.Change.Down(value)
		}
	}
	return layout.ValueOf(k.typeAt(at)).Put(value)
}

// Anew is a value that is laid in a format, in another.
func (k *Kept) Anew(laid []byte, from, to uint32) ([]byte, error) {
	value, err := k.Take(laid, from)
	if err != nil {
		return nil, err
	}
	return k.Lay(value, to)
}

// Writing is the format that the app is to write.
func Writing() uint32 {
	if format, older := host.DB.Writing(); older {
		return format
	}
	return Newest
}

// rewrite writes values, each after its key, in the format that the app is to write, once the migrations
// up to that one did with each what they do.
func rewrite(args [][]byte) ([]byte, error) {
	writing := Writing()
	for entry := range slices.Chunk(args, 2) {
		if len(entry) < 2 {
			break
		}
		of, at := Of(entry[0])
		if of == nil {
			continue
		}
		if of.Pages != nil {
			// What it held is to be read again: an earlier page that was given may have written in this one.
			page := at.Key[len(of.Prefix):]
			slot := int64(pages.Beside)
			if len(page) >= 4 {
				slot = int64(binary.BigEndian.Uint32(page))
			}
			of.Pages(entry[0][:len(entry[0])-len(page)], slot, writing)
			continue
		}
		before, _, _ := layout.Unmark(entry[1])
		value, err := of.Read(entry[1])
		if err != nil {
			return nil, fmt.Errorf("the value at %q: %w", entry[0], err)
		}
		for _, s := range of.steps {
			if s.Visit != nil && before < s.format && s.format <= writing {
				s.Visit(entry[0], at, value)
			}
		}
		held, err := of.Write(value, writing)
		if err != nil {
			return nil, err
		}
		host.DB.Put(entry[0], held, host.Lasts)
	}
	return nil, nil
}

func runOnce(args [][]byte) ([]byte, error) {
	if len(args) == 0 {
		return nil, errors.New("which migration is not said")
	}
	number, err := strconv.ParseUint(string(args[0]), 10, 32)
	run := runs[uint32(number)]
	if err != nil || run == nil {
		return nil, fmt.Errorf("there is no migration %s that runs once", args[0])
	}
	run()
	return nil, nil
}

// say is the formats as the database reads them.
func say() string {
	var told strings.Builder
	for _, prefix := range slices.Sorted(maps.Keys(kept)) {
		steps := kept[prefix].steps
		oldest := uint32(layout.FirstFormat)
		for i, s := range steps {
			if s.settled() {
				oldest, steps = s.format, kept[prefix].steps[i+1:]
			}
		}
		fmt.Fprintf(&told, "map %s %d", hex.EncodeToString([]byte(prefix)), oldest)
		lost := func(s step) bool { return s.Change != nil && s.Change.Down == nil }
		// An upgrade by several versions may change a map more than once.
		for len(steps) > 0 {
			next := slices.IndexFunc(steps, func(s step) bool { return s.format != steps[0].format })
			if next < 0 {
				next = len(steps)
			}
			fmt.Fprintf(&told, " %d", steps[0].format)
			if slices.ContainsFunc(steps[:next], lost) {
				told.WriteString("!")
			}
			steps = steps[next:]
		}
		told.WriteString("\n")
	}
	for _, number := range Runs() {
		fmt.Fprintf(&told, "once %d\n", number)
	}
	fmt.Fprintf(&told, "settled %d\n", past)
	return told.String()
}
