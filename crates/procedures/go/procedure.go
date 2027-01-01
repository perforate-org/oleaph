package oleaph

import (
	"errors"
	"fmt"
	"reflect"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Query declares a procedure that only reads: a function that other apps, "oleaph call" and assistants
// call by its name. Call Query in main.
//
//	type StockOf struct {
//		Item string `json:"item" doc:"the item's name"`
//	}
//
//	oleaph.Query("stock", "How many of an item are left", func(of StockOf) (int, error) {
//		left, _ := stock.Get(of.Item)
//		return left, nil
//	})
//
// A is a struct: its fields are the arguments, in their order, by the names that JSON gives them. Their
// tag "doc" says what they are, to whoever looks for a procedure to call. A field that is a pointer may
// be left out, and is nil then. An argument, and what is returned, is text if it is a string, bytes if
// it is a []byte, "true" or "false" if it is a bool, an integer in decimal, and anything else in JSON.
//
// The caller is told what the error says. An app that panics tells it only that the procedure failed.
func Query[A, R any](name, description string, run func(A) (R, error)) {
	procedure(name, description, host.Reads, run)
}

// Update declares a procedure that may write, as [Query] does one that reads. Where it returns an error
// or panics, none of its writes apply.
func Update[A, R any](name, description string, run func(A) (R, error)) {
	procedure(name, description, host.Writes, run)
}

func procedure[A, R any](name, description string, access host.Access, run func(A) (R, error)) {
	takes := argumentsOf(reflect.TypeFor[A]())
	returns := argument[R]()
	calls.Declare(name, func(args [][]byte) ([]byte, error) {
		var given A
		if err := takes.read(args, reflect.ValueOf(&given).Elem()); err != nil {
			return nil, err
		}
		said, err := run(given)
		if err != nil {
			return nil, err
		}
		return returns.bytes(said), nil
	})
	calls.Describe(calls.Card{
		Name: name, Description: description, Access: access,
		Parameters: takes.parameters(), Results: namesOf(reflect.TypeFor[R]()),
	})
}

// argument is how a value of type T is given to a procedure, or returned by one.
func argument[T any]() held[T] { return held[T]{layout.ArgumentOf(reflect.TypeFor[T]())} }

// arguments is the fields of a struct as a procedure is given them, one after another.
type arguments []field

type field struct {
	at          int
	name        string
	description string
	kind        calls.Kind
	need        calls.Need
	layout.Value
}

func argumentsOf(t reflect.Type) (all arguments) {
	if t.Kind() != reflect.Struct {
		panic(fmt.Sprintf("oleaph: a procedure takes a struct of its arguments, not a %v", t))
	}
	for i := range t.NumField() {
		f := t.Field(i)
		name := layout.NameOf(f)
		if name == "" {
			continue
		}
		need, of := calls.Required, f.Type
		if of.Kind() == reflect.Pointer {
			need, of = calls.Optional, of.Elem()
		} else if len(all) > 0 && all[len(all)-1].need == calls.Optional {
			panic(fmt.Sprintf("oleaph: %v.%s follows one that may be left out: make it a pointer too", t, f.Name))
		}
		all = append(all, field{i, name, f.Tag.Get("doc"), kindOf(of), need, layout.ArgumentOf(of)})
	}
	return all
}

func kindOf(t reflect.Type) calls.Kind {
	switch t.Kind() {
	case reflect.Bool:
		return calls.Boolean
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64,
		reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		return calls.Integer
	case reflect.Slice:
		if t.Elem().Kind() == reflect.Uint8 {
			return calls.Bytes
		}
	}
	return calls.Text
}

// read sets the fields of v to args.
func (all arguments) read(args [][]byte, v reflect.Value) error {
	if len(args) > len(all) {
		return fmt.Errorf("%d arguments of a procedure that takes %d", len(args), len(all))
	}
	for i, f := range all {
		if i >= len(args) {
			if f.need == calls.Required {
				return fmt.Errorf("no argument %q", f.name)
			}
			continue
		}
		to := v.Field(f.at)
		if f.need == calls.Optional {
			to.Set(reflect.New(to.Type().Elem()))
			to = to.Elem()
		}
		if err := f.Take(args[i], to); err != nil {
			return fmt.Errorf("the argument %q is not a %v", f.name, to.Type())
		}
	}
	return nil
}

var errLeftOut = errors.New("an argument follows one that is left out")

// put is what read sets the fields of v by.
func (all arguments) put(v reflect.Value) (args [][]byte, err error) {
	for i, f := range all {
		of := v.Field(f.at)
		if f.need == calls.Optional {
			if of.IsNil() {
				continue
			}
			of = of.Elem()
		}
		if len(args) < i {
			return nil, errLeftOut
		}
		arg, err := f.Put(of)
		if err != nil {
			return nil, fmt.Errorf("the argument %q: %w", f.name, err)
		}
		args = append(args, arg)
	}
	return args, nil
}

func (all arguments) parameters() (told []calls.Parameter) {
	for _, f := range all {
		told = append(told, calls.Parameter{Name: f.name, Description: f.description, Kind: f.kind, Need: f.need})
	}
	return told
}

// namesOf is what JSON calls the fields of a struct: none of anything else.
func namesOf(t reflect.Type) (names []string) {
	if t.Kind() != reflect.Struct {
		return nil
	}
	for f := range t.Fields() {
		if name := layout.NameOf(f); name != "" {
			names = append(names, name)
		}
	}
	return names
}
