package query

import (
	"errors"
	"fmt"
	"reflect"
)

// What a frame asks, by its first byte: `Statement` of oleaph-gql.
const (
	asksGQL = 0
	asksSQL = 14
)

// GQL is the frame that asks the query, whose parameters go by names.
func GQL(asked string, parameters map[string]any) ([]byte, error) {
	if parameters == nil {
		parameters = map[string]any{}
	}
	return put(text([]byte{asksGQL}, asked), reflect.ValueOf(parameters))
}

// SQL is the frame that asks the query, whose parameters go by their place.
func SQL(asked string, parameters []any) ([]byte, error) {
	if parameters == nil {
		parameters = []any{}
	}
	return put(text([]byte{asksSQL}, asked), reflect.ValueOf(parameters))
}

// column is one of an answer.
type column struct {
	name  string
	scale int
}

var errColumns = errors.New("a row has several columns: take it as a struct, or as a map")

// Rows reads an answer, each row as a T: a struct that has a field for each column by its name, a map of
// them, or the value of the only one.
func Rows[T any](answer []byte) ([]T, error) {
	r := &taking{reader: reader{rest: answer}}
	columns := make([]column, r.count())
	names := make([]string, len(columns))
	for i := range columns {
		names[i] = string(r.sized())
		columns[i] = column{names[i], int(r.byte())}
	}
	t := reflect.TypeFor[T]()
	each, err := by(t, names)
	if err != nil {
		return nil, err
	}
	rows := make([]T, int(r.uint32()))
	for i := range rows {
		row := reflect.ValueOf(&rows[i]).Elem()
		for at, c := range columns {
			r.scale = c.scale
			if err := each(r, row, at); err != nil {
				return nil, fmt.Errorf("oleaph: row %d, column %s: %w", i, c.name, err)
			}
		}
	}
	if r.short {
		return nil, fmt.Errorf("oleaph: %w", errShort)
	}
	return rows, nil
}

// by is what reads the next value, of the column at, into its place in a row of type t.
func by(t reflect.Type, names []string) (func(r *taking, row reflect.Value, at int) error, error) {
	switch {
	case t.Kind() == reflect.Struct && !isValue(t):
		places := make([][]int, len(names))
		for _, f := range fieldsOf(t) {
			at := f.place(names)
			if at < 0 {
				return nil, fmt.Errorf("oleaph: %v has the field %s, and the answer the columns %q", t, f.name, names)
			}
			if places[at] != nil {
				return nil, fmt.Errorf("oleaph: %v has two fields for the column %s", t, names[at])
			}
			places[at] = f.index
		}
		return func(r *taking, row reflect.Value, at int) error {
			if places[at] == nil {
				return r.skip()
			}
			return r.into(row.FieldByIndex(places[at]))
		}, nil
	case t.Kind() == reflect.Map && t.Key().Kind() == reflect.String:
		return func(r *taking, row reflect.Value, at int) error {
			if row.IsNil() {
				row.Set(reflect.MakeMapWithSize(t, len(names)))
			}
			held := reflect.New(t.Elem()).Elem()
			err := r.into(held)
			row.SetMapIndex(reflect.ValueOf(names[at]).Convert(t.Key()), held)
			return err
		}, nil
	case len(names) > 1:
		return nil, fmt.Errorf("oleaph: %w, not as %v", errColumns, t)
	}
	return func(r *taking, row reflect.Value, _ int) error { return r.into(row) }, nil
}
