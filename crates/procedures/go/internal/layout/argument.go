package layout

import (
	"reflect"
	"strconv"
	"strings"
)

// ArgumentOf is how a procedure is given, or returns, a value of type t: as [ValueOf] lays it out, but
// a bool as "true" or "false", and bytes as they are, as no format is kept of them.
func ArgumentOf(t reflect.Type) Value {
	switch held := ValueOf(t).(type) {
	case boolValue:
		return boolArgument{}
	case bytesValue:
		return bytesArgument{}
	default:
		return held
	}
}

type boolArgument struct{}

func (boolArgument) Put(v reflect.Value) ([]byte, error) {
	return strconv.AppendBool(nil, v.Bool()), nil
}

func (boolArgument) Take(from []byte, v reflect.Value) error {
	if s := string(from); s != "true" && s != "false" {
		return errMalformed
	}
	v.SetBool(from[0] == 't')
	return nil
}

type bytesArgument struct{}

func (bytesArgument) Put(v reflect.Value) ([]byte, error) { return v.Bytes(), nil }

func (bytesArgument) Take(from []byte, v reflect.Value) error {
	v.SetBytes(from)
	return nil
}

// NameOf is what JSON calls the field of a struct, or "" if it leaves the field out.
func NameOf(field reflect.StructField) string {
	name, _, _ := strings.Cut(field.Tag.Get("json"), ",")
	switch {
	case !field.IsExported() || name == "-":
		return ""
	case name == "":
		return field.Name
	}
	return name
}
