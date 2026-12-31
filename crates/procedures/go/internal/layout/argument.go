package layout

import (
	"reflect"
	"strconv"
	"strings"
)

// ArgumentOf is how a procedure is given, or returns, a value of type t: as [ValueOf] lays it out, but
// a bool as "true" or "false".
func ArgumentOf(t reflect.Type) Value {
	held := ValueOf(t)
	if _, is := held.(boolValue); is {
		return boolArgument{}
	}
	return held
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
