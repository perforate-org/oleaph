package oleaph

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"os"
	"reflect"
	"strconv"
	"testing"
)

// layouts is what every language's SDK is held to.
type layouts struct {
	Keys, Values, Malformed []struct {
		Kind, Value any
		Hex         string
	}
	Maps []struct {
		Map struct {
			Named *string
			Plot  any
		}
		Key struct{ Kind, Value any }
		Hex string
	}
	Formats []struct {
		Format     uint32
		Value, Hex string
	}
	Marks []string
}

func readLayouts(t *testing.T) (all layouts) {
	t.Helper()
	file, err := os.ReadFile("../../access/data/tests/layout.json")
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
		layout := layoutOfKey(want.Type())
		if got := hex.EncodeToString(layout.put(nil, want)); got != example.Hex {
			t.Errorf("%v %v is %s, not %s", example.Kind, example.Value, got, example.Hex)
		}
		got := reflect.New(want.Type()).Elem()
		rest, ok := layout.take(append(unhex(t, example.Hex), 7), got)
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
		if rest, ok := layoutOfKey(of.Type()).take(unhex(t, example.Hex), of); ok && len(rest) == 0 {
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
		layout := layoutOfValue(want.Type())
		got, err := layout.put(want)
		if err != nil || hex.EncodeToString(got) != example.Hex {
			t.Errorf("%v %v is %x, %v, not %s", example.Kind, example.Value, got, err, example.Hex)
		}
		back := reflect.New(want.Type()).Elem()
		if err := layout.take(got, back); err != nil || !reflect.DeepEqual(back.Interface(), want.Interface()) {
			t.Errorf("%s reads as %v, %v", example.Hex, back, err)
		}
	}
	if tried < 10 {
		t.Errorf("tried only %d", tried)
	}
}

func TestMapsAreLaidOutAsInEveryLanguage(t *testing.T) {
	tried := 0
	for _, example := range readLayouts(t).Maps {
		if example.Map.Named == nil || example.Map.Plot != nil {
			continue
		}
		tried++
		key, _ := typed(t, example.Key.Kind, example.Key.Value)
		at := layoutOfKey(key.Type()).put(NewMap[string, string](*example.Map.Named).prefix, key)
		if hex.EncodeToString(at) != example.Hex {
			t.Errorf("%q %v is %x, not %s", *example.Map.Named, key, at, example.Hex)
		}
	}
	if tried < 3 {
		t.Errorf("tried only %d", tried)
	}
}

func TestBytesOfTheFirstFormatAreReadAndOthersRefused(t *testing.T) {
	all := readLayouts(t)
	for _, example := range all.Formats {
		var got []byte
		err := bytesValue{}.take(unhex(t, example.Hex), reflect.ValueOf(&got).Elem())
		if example.Format != firstFormat {
			if err == nil {
				t.Errorf("%s, of format %d, reads as %x", example.Hex, example.Format, got)
			}
			continue
		}
		if err != nil || hex.EncodeToString(got) != example.Value {
			t.Errorf("%s reads as %x, %v", example.Hex, got, err)
		}
		if put, err := (bytesValue{}).put(reflect.ValueOf(got)); err != nil || hex.EncodeToString(put) != example.Hex {
			t.Errorf("%s is kept as %x, %v", example.Value, put, err)
		}
	}
	for _, mark := range all.Marks {
		var got []byte
		if err := (bytesValue{}).take(unhex(t, mark), reflect.ValueOf(&got).Elem()); err == nil {
			t.Errorf("%s reads as %x", mark, got)
		}
	}
}

func TestWhatCannotBeKeptFailsTheBuild(t *testing.T) {
	for name, declare := range map[string]func(){
		"a float as a key":            func() { NewMap[float64, string]("m") },
		"a slice as a key":            func() { NewMap[[]string, string]("m") },
		"an empty struct as a key":    func() { NewMap[struct{}, string]("m") },
		"a key with a hidden field":   func() { NewMap[struct{ id int }, string]("m") },
		"a function as a value":       func() { NewMap[string, func()]("m") },
		"a complex number as a value": func() { NewMap[string, complex128]("m") },
	} {
		if refusalOf(declare) == nil {
			t.Errorf("%s is taken", name)
		}
	}
}

// refusalOf is what f panics with.
func refusalOf(f func()) (why any) {
	defer func() { why = recover() }()
	f()
	return nil
}
