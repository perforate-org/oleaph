package layout

import (
	"bytes"
	jsonv2 "encoding/json/v2"
	"errors"
	"fmt"
	"reflect"
	"strconv"
	"unicode/utf8"
)

// Value lays out a type of value: text and bytes as they are, integers in decimal, a bool as 1
// or 0, as every other language's SDK does, and anything else as JSON.
type Value interface {
	Put(v reflect.Value) ([]byte, error)
	Take(from []byte, v reflect.Value) error
}

var errMalformed = errors.New("it holds something else")

// ValueOf is the layout of values of type t. It panics if t cannot be a value, which, as maps
// are declared in variables, fails the build.
func ValueOf(t reflect.Type) Value {
	switch t.Kind() {
	case reflect.String:
		return textValue{}
	case reflect.Bool:
		return boolValue{}
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		return intValue{}
	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		return uintValue{}
	case reflect.Slice:
		if t.Elem().Kind() == reflect.Uint8 {
			return bytesValue{}
		}
	case reflect.Chan, reflect.Func, reflect.Complex64, reflect.Complex128, reflect.UnsafePointer:
		panic(fmt.Sprintf("oleaph: %v cannot be a value: JSON has nothing like it", t))
	}
	return jsonValue{}
}

type textValue struct{}

func (textValue) Put(v reflect.Value) ([]byte, error) {
	return []byte(v.String()), Text(v.String())
}

func (textValue) Take(from []byte, v reflect.Value) error {
	if !utf8.Valid(from) {
		return errMalformed
	}
	v.SetString(string(from))
	return nil
}

type boolValue struct{}

func (boolValue) Put(v reflect.Value) ([]byte, error) {
	if v.Bool() {
		return []byte("1"), nil
	}
	return []byte("0"), nil
}

func (boolValue) Take(from []byte, v reflect.Value) error {
	if len(from) != 1 || from[0] != '0' && from[0] != '1' {
		return errMalformed
	}
	v.SetBool(from[0] == '1')
	return nil
}

type intValue struct{}

func (intValue) Put(v reflect.Value) ([]byte, error) { return strconv.AppendInt(nil, v.Int(), 10), nil }

func (intValue) Take(from []byte, v reflect.Value) error {
	n, err := strconv.ParseInt(string(from), 10, v.Type().Bits())
	if err != nil || !bytes.Equal(strconv.AppendInt(nil, n, 10), from) {
		return errMalformed
	}
	v.SetInt(n)
	return nil
}

type uintValue struct{}

func (uintValue) Put(v reflect.Value) ([]byte, error) {
	return strconv.AppendUint(nil, v.Uint(), 10), nil
}

func (uintValue) Take(from []byte, v reflect.Value) error {
	n, err := strconv.ParseUint(string(from), 10, v.Type().Bits())
	if err != nil || !bytes.Equal(strconv.AppendUint(nil, n, 10), from) {
		return errMalformed
	}
	v.SetUint(n)
	return nil
}

// marked is what a value begins with that says which format it is in. One of the first format does so
// only if it would begin with this byte itself.
const (
	marked      = 0xc1
	firstFormat = 1
)

type bytesValue struct{}

func (bytesValue) Put(v reflect.Value) ([]byte, error) {
	if held := v.Bytes(); len(held) > 0 && held[0] == marked {
		return append([]byte{marked, firstFormat}, held...), nil
	}
	return v.Bytes(), nil
}

func (bytesValue) Take(from []byte, v reflect.Value) error {
	if len(from) > 0 && from[0] == marked {
		if len(from) < 2 || from[1] != firstFormat {
			return errors.New("it is in a later format")
		}
		from = from[2:]
	}
	v.SetBytes(from)
	return nil
}

// Empty is the layout of a value that is only there: nothing is kept of it.
type Empty struct{}

// Put keeps nothing.
func (Empty) Put(reflect.Value) ([]byte, error) { return nil, nil }

// Take refuses all but nothing.
func (Empty) Take(from []byte, _ reflect.Value) error {
	if len(from) > 0 {
		return errMalformed
	}
	return nil
}

type jsonValue struct{}

func (jsonValue) Put(v reflect.Value) ([]byte, error) { return jsonv2.Marshal(v.Interface()) }

func (jsonValue) Take(from []byte, v reflect.Value) error {
	return jsonv2.Unmarshal(from, v.Addr().Interface())
}

// Text says what is wrong with s as text, which is UTF-8 in every language.
func Text(s string) error {
	if !utf8.ValidString(s) {
		return errors.New("the string is not UTF-8: keep it as a []byte")
	}
	return nil
}
