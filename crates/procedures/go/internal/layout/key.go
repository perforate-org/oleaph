package layout

import (
	"encoding/binary"
	"fmt"
	"reflect"
	"unicode/utf8"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Key lays out a type of key in bytes that sort as the keys do, as every other language's SDK
// does: crates/access/data/tests/layout.json has examples.
type Key interface {
	// Put adds v to the end of to.
	Put(to []byte, v reflect.Value) []byte
	// Take sets v to what from begins with, and returns the rest.
	Take(from []byte, v reflect.Value) (rest []byte, ok bool)
}

// KeyOf is the layout of keys of type t. It panics if t cannot be a key, which, as maps are
// declared in variables, fails the build.
func KeyOf(t reflect.Type) Key {
	switch t.Kind() {
	case reflect.String:
		return textKey{}
	case reflect.Bool:
		return boolKey{}
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		return intKey{width: t.Bits() / 8}
	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		return uintKey{width: t.Bits() / 8}
	case reflect.Slice:
		if t.Elem().Kind() == reflect.Uint8 {
			return bytesKey{}
		}
	case reflect.Struct:
		if t.NumField() == 0 {
			break
		}
		fields := make(structKey, t.NumField())
		for i := range fields {
			field := t.Field(i)
			if !field.IsExported() {
				panic(fmt.Sprintf("oleaph: %v cannot be a key: its field %s is not exported", t, field.Name))
			}
			fields[i] = KeyOf(field.Type)
		}
		return fields
	}
	panic(fmt.Sprintf("oleaph: %v cannot be a key: a key is a string, an integer, a bool, a []byte, or a struct of those", t))
}

type textKey struct{}

func (textKey) Put(to []byte, v reflect.Value) []byte {
	if err := Text(v.String()); err != nil {
		host.Refuse(fmt.Sprintf("%q cannot be a key: %v", v, err))
	}
	return PutDelimited(to, v.String())
}

func (textKey) Take(from []byte, v reflect.Value) ([]byte, bool) {
	text, rest, ok := takeDelimited(from)
	if !ok || !utf8.Valid(text) {
		return nil, false
	}
	v.SetString(string(text))
	return rest, true
}

type bytesKey struct{}

func (bytesKey) Put(to []byte, v reflect.Value) []byte { return PutDelimited(to, v.Bytes()) }

func (bytesKey) Take(from []byte, v reflect.Value) ([]byte, bool) {
	held, rest, ok := takeDelimited(from)
	if ok {
		v.SetBytes(held)
	}
	return rest, ok
}

type boolKey struct{}

func (boolKey) Put(to []byte, v reflect.Value) []byte {
	if v.Bool() {
		return append(to, 1)
	}
	return append(to, 0)
}

func (boolKey) Take(from []byte, v reflect.Value) ([]byte, bool) {
	if len(from) == 0 || from[0] > 1 {
		return nil, false
	}
	v.SetBool(from[0] == 1)
	return from[1:], true
}

// uintKey is an integer of width bytes, the largest first.
type uintKey struct{ width int }

func (k uintKey) Put(to []byte, v reflect.Value) []byte { return putUint(to, v.Uint(), k.width) }

func (k uintKey) Take(from []byte, v reflect.Value) ([]byte, bool) {
	n, rest, ok := takeUint(from, k.width)
	if ok {
		v.SetUint(n)
	}
	return rest, ok
}

// intKey is a uintKey whose sign is flipped, so that negative integers sort first.
type intKey struct{ width int }

func (k intKey) sign() uint64 { return 1 << (k.width*8 - 1) }

func (k intKey) Put(to []byte, v reflect.Value) []byte {
	return putUint(to, uint64(v.Int())^k.sign(), k.width)
}

func (k intKey) Take(from []byte, v reflect.Value) ([]byte, bool) {
	n, rest, ok := takeUint(from, k.width)
	if ok {
		unused := 64 - k.width*8
		v.SetInt(int64((n^k.sign())<<unused) >> unused)
	}
	return rest, ok
}

// structKey is the fields one after another.
type structKey []Key

func (k structKey) Put(to []byte, v reflect.Value) []byte {
	for i, field := range k {
		to = field.Put(to, v.Field(i))
	}
	return to
}

func (k structKey) Take(from []byte, v reflect.Value) (rest []byte, ok bool) {
	for i, field := range k {
		if from, ok = field.Take(from, v.Field(i)); !ok {
			return nil, false
		}
	}
	return from, true
}

func putUint(to []byte, n uint64, width int) []byte {
	var all [8]byte
	binary.BigEndian.PutUint64(all[:], n)
	return append(to, all[len(all)-width:]...)
}

func takeUint(from []byte, width int) (n uint64, rest []byte, ok bool) {
	if len(from) < width {
		return 0, nil, false
	}
	for _, b := range from[:width] {
		n = n<<8 | uint64(b)
	}
	return n, from[width:], true
}

// What ends a part of a key of any length, and what follows a zero within it.
const (
	delimiter = 0x01
	escaped   = 0xff
)

// PutDelimited adds part so that it sorts before any longer one it begins, and what follows it is
// told apart from it.
func PutDelimited[T string | []byte](to []byte, part T) []byte {
	for i := range len(part) {
		to = append(to, part[i])
		if part[i] == 0 {
			to = append(to, escaped)
		}
	}
	return append(to, 0, delimiter)
}

func takeDelimited(from []byte) (part, rest []byte, ok bool) {
	part = []byte{}
	for i := 0; i < len(from); i++ {
		if from[i] != 0 {
			part = append(part, from[i])
			continue
		}
		i++
		switch {
		case i < len(from) && from[i] == delimiter:
			return part, from[i+1:], true
		case i < len(from) && from[i] == escaped:
			part = append(part, 0)
		default:
			return nil, nil, false
		}
	}
	return nil, nil, false
}
