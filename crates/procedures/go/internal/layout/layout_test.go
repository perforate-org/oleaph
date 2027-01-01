package layout

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"math"
	"os"
	"reflect"
	"slices"
	"strconv"
	"testing"
)

// layouts is what every language's SDK is held to.
type layouts struct {
	Keys, Values, Malformed []struct {
		Kind, Value any
		Hex         string
	}
	Formats []struct {
		Format     uint32
		Value, Hex string
	}
	Marks []string
}

func readLayouts(t *testing.T) (all layouts) {
	t.Helper()
	file, err := os.ReadFile("../../../../access/data/tests/layout.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(file, &all); err != nil {
		t.Fatal(err)
	}
	return all
}

// typed is value as a Go value of kind. No type in Go is like the kinds it does not know.
func typed(t *testing.T, kind, value any) (reflect.Value, bool) {
	t.Helper()
	if kinds, ok := kind.([]any); ok {
		fields := make([]reflect.StructField, len(kinds))
		values := make([]reflect.Value, len(kinds))
		for i, kind := range kinds {
			field, ok := typed(t, kind, value.([]any)[i])
			if !ok {
				return field, false
			}
			fields[i] = reflect.StructField{Name: "F" + strconv.Itoa(i), Type: field.Type()}
			values[i] = field
		}
		made := reflect.New(reflect.StructOf(fields)).Elem()
		for i, field := range values {
			made.Field(i).Set(field)
		}
		return made, true
	}
	of, ok := map[any]reflect.Type{
		"bool": reflect.TypeFor[bool](), "text": reflect.TypeFor[string](), "bytes": reflect.TypeFor[[]byte](),
		"u8": reflect.TypeFor[uint8](), "u16": reflect.TypeFor[uint16](), "u32": reflect.TypeFor[uint32](), "u64": reflect.TypeFor[uint64](),
		"i8": reflect.TypeFor[int8](), "i16": reflect.TypeFor[int16](), "i32": reflect.TypeFor[int32](), "i64": reflect.TypeFor[int64](),
	}[kind]
	if !ok {
		return reflect.Value{}, false
	}
	made := reflect.New(of).Elem()
	switch value := value.(type) {
	case nil:
	case bool:
		made.SetBool(value)
	case string:
		switch {
		case kind == "text":
			made.SetString(value)
		case kind == "bytes":
			made.SetBytes(unhex(t, value))
		case made.CanInt():
			n, err := strconv.ParseInt(value, 10, 64)
			if err != nil {
				t.Fatal(err)
			}
			made.SetInt(n)
		default:
			n, err := strconv.ParseUint(value, 10, 64)
			if err != nil {
				t.Fatal(err)
			}
			made.SetUint(n)
		}
	}
	return made, true
}

func unhex(t *testing.T, s string) []byte {
	t.Helper()
	b, err := hex.DecodeString(s)
	if err != nil {
		t.Fatal(err)
	}
	return b
}

func TestKeysAreLaidOutAsInEveryLanguage(t *testing.T) {
	tried := 0
	for _, example := range readLayouts(t).Keys {
		want, ok := typed(t, example.Kind, example.Value)
		if !ok {
			continue
		}
		tried++
		layout := KeyOf(want.Type())
		if got := hex.EncodeToString(layout.Put(nil, want)); got != example.Hex {
			t.Errorf("%v %v is %s, not %s", example.Kind, example.Value, got, example.Hex)
		}
		got := reflect.New(want.Type()).Elem()
		rest, ok := layout.Take(append(unhex(t, example.Hex), 7), got)
		if !ok || !bytes.Equal(rest, []byte{7}) || !reflect.DeepEqual(got.Interface(), want.Interface()) {
			t.Errorf("%s reads as %v, %v, %v", example.Hex, got, rest, ok)
		}
	}
	if tried < 15 {
		t.Errorf("tried only %d", tried)
	}
}

func TestMalformedKeysAreRefused(t *testing.T) {
	tried := 0
	for _, example := range readLayouts(t).Malformed {
		of, ok := typed(t, example.Kind, nil)
		if !ok {
			continue
		}
		tried++
		if rest, ok := KeyOf(of.Type()).Take(unhex(t, example.Hex), of); ok && len(rest) == 0 {
			t.Errorf("%s reads as the %v %v", example.Hex, example.Kind, of)
		}
	}
	if tried < 6 {
		t.Errorf("tried only %d", tried)
	}
}

func TestValuesAreLaidOutAsInEveryLanguage(t *testing.T) {
	tried := 0
	for _, example := range readLayouts(t).Values {
		want, ok := typed(t, example.Kind, example.Value)
		if !ok {
			continue
		}
		tried++
		layout := ValueOf(want.Type())
		got, err := layout.Put(want)
		if err != nil || hex.EncodeToString(got) != example.Hex {
			t.Errorf("%v %v is %x, %v, not %s", example.Kind, example.Value, got, err, example.Hex)
		}
		back := reflect.New(want.Type()).Elem()
		if err := layout.Take(got, back); err != nil || !reflect.DeepEqual(back.Interface(), want.Interface()) {
			t.Errorf("%s reads as %v, %v", example.Hex, back, err)
		}
	}
	if tried < 10 {
		t.Errorf("tried only %d", tried)
	}
}

func TestAFormatIsMarkedAsInEveryLanguage(t *testing.T) {
	all := readLayouts(t)
	for _, example := range all.Formats {
		if kept := Mark(example.Format, unhex(t, example.Value)); hex.EncodeToString(kept) != example.Hex {
			t.Errorf("%s of format %d is kept as %x", example.Value, example.Format, kept)
		}
		format, value, err := Unmark(unhex(t, example.Hex))
		if err != nil || format != example.Format || hex.EncodeToString(value) != example.Value {
			t.Errorf("%s reads as %x of format %d, %v", example.Hex, value, format, err)
		}
	}
	for _, mark := range all.Marks {
		if format, value, err := Unmark(unhex(t, mark)); err == nil {
			t.Errorf("%s reads as %x of format %d", mark, value, format)
		}
	}
}

func TestAKeyIsLocated(t *testing.T) {
	name := func(step Step, name string) []byte { return PutDelimited([]byte{byte(step)}, name) }
	unsplit := slices.Concat([]byte{InScope}, name(StepName, "chat"), name(StepKind, "room"), []byte{byte(AMap), 7})
	split := slices.Concat([]byte{InScope}, name(StepName, "chat"), name(StepText, "a\x00"), name(StepInteger, "-3"),
		name(StepInteger, "18446744073709551615"), name(StepKind, "room"), name(StepBytes, "b"), []byte{byte(AMap), 7})
	at, err := Locate(append(PutDelimited([]byte{InPlot}, "p"), split...))
	parts := []any{"a\x00", int64(-3), uint64(math.MaxUint64), []byte("b")}
	if err != nil || string(at.Plot) != "p" || !bytes.Equal(at.Key, unsplit) || !reflect.DeepEqual(at.Parts, parts) {
		t.Errorf("%+v, %v", at, err)
	}
	if at, err := Locate([]byte("users\x00\x01")); err != nil || at.Plot != nil || at.Parts != nil || string(at.Key) != "users\x00\x01" {
		t.Errorf("%+v, %v", at, err)
	}
	for _, key := range [][]byte{{InPlot, 1}, {InScope}, {InScope, 9, 0, 1}, {InScope, 1, 1}, {InScope, 1, 0, 1}} {
		if at, err := Locate(key); err == nil {
			t.Errorf("%x lies at %+v", key, at)
		}
	}
}

func TestWhatCannotBeKeptFailsTheBuild(t *testing.T) {
	for name, declare := range map[string]func(){
		"a float as a key":            func() { KeyOf(reflect.TypeFor[float64]()) },
		"a slice as a key":            func() { KeyOf(reflect.TypeFor[[]string]()) },
		"an empty struct as a key":    func() { KeyOf(reflect.TypeFor[struct{}]()) },
		"a key with a hidden field":   func() { KeyOf(reflect.TypeFor[struct{ id int }]()) },
		"a function as a value":       func() { ValueOf(reflect.TypeFor[func()]()) },
		"a complex number as a value": func() { ValueOf(reflect.TypeFor[complex128]()) },
	} {
		if !panics(declare) {
			t.Errorf("%s is taken", name)
		}
	}
}

func panics(f func()) (did bool) {
	defer func() { did = recover() != nil }()
	f()
	return false
}
