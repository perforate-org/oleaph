package query

import (
	"bytes"
	"encoding/json"
	"errors"
	"math"
	"math/big"
	"net/netip"
	"reflect"
	"strings"
	"testing"
	"time"
)

// answer is one row whose columns hold the values.
func answer(t *testing.T, columns []string, values ...any) []byte {
	t.Helper()
	to := order.AppendUint32(nil, uint32(len(columns)))
	for _, name := range columns {
		to = append(text(to, name), 0)
	}
	to = order.AppendUint32(to, 1)
	for _, v := range values {
		var err error
		if to, err = put(to, reflect.ValueOf(v)); err != nil {
			t.Fatal(err)
		}
	}
	return to
}

func again[T any](t *testing.T, given any) T {
	t.Helper()
	rows, err := Rows[T](answer(t, []string{"a"}, given))
	if err != nil {
		t.Fatalf("%v: %v", given, err)
	}
	return rows[0]
}

func TestAQueryLiesAsItsTextAndItsParameters(t *testing.T) {
	gql, _ := GQL("", nil)
	sql, _ := SQL("", nil)
	if !bytes.Equal(gql, []byte{0, 0, 0, 0, 0, 30, 0, 0, 0, 0}) || !bytes.Equal(sql, []byte{14, 0, 0, 0, 0, 28, 0, 0, 0, 0}) {
		t.Errorf("%v %v", gql, sql)
	}
}

func TestValuesLieAsInEveryLanguage(t *testing.T) {
	for _, c := range []struct {
		given any
		laid  []byte
	}{
		{nil, []byte{0}},
		{(*int)(nil), []byte{0}},
		{true, []byte{1, 1}},
		{int8(-1), []byte{5, 255, 255, 255, 255, 255, 255, 255, 255}},
		{uint64(math.MaxUint64), []byte{11, 255, 255, 255, 255, 255, 255, 255, 255}},
		{Decimal("2.50"), []byte{17, 1, 25}},
		{Decimal("0.00"), []byte{17, 0, 0}},
		{Decimal("-0.00000256"), []byte{17, 0x8f, 8, 0, 1}},
		{netip.MustParsePrefix("10.1.2.3/8"), []byte{40, 8, 4, 10, 1, 2, 3}},
		{netip.MustParsePrefix("10.0.0.0/8"), []byte{41, 8, 4, 10, 0, 0, 0}},
		{[]byte("a"), []byte{19, 1, 0, 0, 0, 'a'}},
		{struct {
			B bool `json:"b"`
		}{}, []byte{30, 1, 0, 0, 0, 1, 0, 0, 0, 'b', 1, 0}},
	} {
		laid, err := put(nil, reflect.ValueOf(c.given))
		if err != nil || !bytes.Equal(laid, c.laid) {
			t.Errorf("%v lies as %v (%v), not %v", c.given, laid, err, c.laid)
		}
	}
	for _, given := range []any{Decimal("1."), Decimal(".5"), Decimal("1e3"), Decimal("--1"), Decimal(strings.Repeat("9", 39)),
		make(chan int), "\xff", TimeOfDay{Hour: 24}, map[int]int{}, new(big.Int).Lsh(big.NewInt(1), 256), struct{}{}} {
		if laid, err := put(nil, reflect.ValueOf(given)); err == nil {
			t.Errorf("%v lies as %v", given, laid)
		}
	}
}

func TestAValueIsReadAsItWas(t *testing.T) {
	far := new(big.Int).Lsh(big.NewInt(-1), 127)
	utc := time.UTC
	for _, given := range []any{
		true, int64(-7), uint64(math.MaxUint64), 0.5, "é", []byte{0}, Decimal("-0.05"), Decimal("120"), far,
		new(big.Int).Lsh(big.NewInt(1), 255), UUID{1, 15: 2}, netip.MustParsePrefix("2001:db8::/32"),
		Date{1969, 12, 31}, Date{-271821, 4, 19}, TimeOfDay{23, 59, 59, 123456789}, ZonedTime{TimeOfDay{1, 2, 3, 0}, -12600},
		ZonedTime{TimeOfDay: TimeOfDay{Hour: 1}}, LocalDateTime{Date{1969, 12, 31}, TimeOfDay{23, 59, 59, 999999999}},
		LocalDateTime{Date{9999, 12, 31}, TimeOfDay{}}, time.Date(1969, 12, 31, 23, 59, 59, 5, utc),
		time.Date(1, 1, 1, 0, 0, 0, 1, utc), 90 * time.Minute, Interval{Months: -1, Time: 1},
		nil, []any{int64(1), "a", nil}, map[string]any{"a": int64(1), "b": []any{}},
	} {
		if read := again[any](t, given); !reflect.DeepEqual(read, given) {
			t.Errorf("%#v is read as %#v", given, read)
		}
	}
	there := time.Date(2026, 12, 24, 18, 30, 0, 1, time.FixedZone("", 9*3600))
	if read := again[time.Time](t, ZonedDateTime{there}); read.Format(time.RFC3339Nano) != "2026-12-24T18:30:00.000000001+09:00" {
		t.Error(read)
	}
	if read := again[ZonedDateTime](t, ZonedDateTime{there}); !read.Equal(there) {
		t.Error(read)
	}
}

func TestAColumnIsTakenAsWhatHoldsIt(t *testing.T) {
	type name string
	if read := again[name](t, "ann"); read != "ann" {
		t.Error(read)
	}
	if read := again[uint8](t, 255); read != 255 {
		t.Error(read)
	}
	if read := again[*int](t, 3); *read != 3 {
		t.Error(read)
	}
	if read := again[*int](t, nil); read != nil {
		t.Error(read)
	}
	if read := again[float64](t, Decimal("2.5")); read != 2.5 {
		t.Error(read)
	}
	if read := again[Decimal](t, 12); read != "12" {
		t.Error(read)
	}
	if read := again[[]int16](t, []int{1, -2}); !reflect.DeepEqual(read, []int16{1, -2}) {
		t.Error(read)
	}
	if read := again[[16]byte](t, UUID{9}); read != [16]byte{9} {
		t.Error(read)
	}
	if read := again[netip.Addr](t, netip.MustParseAddr("::1")); read != netip.IPv6Loopback() {
		t.Error(read)
	}
	if read := again[big.Int](t, 5); read.Int64() != 5 {
		t.Error(read)
	}
	for _, refused := range []func() error{
		func() error { _, err := Rows[int8](answer(t, []string{"a"}, 128)); return err },
		func() error { _, err := Rows[uint](answer(t, []string{"a"}, -1)); return err },
		func() error { _, err := Rows[int](answer(t, []string{"a"}, 1.0)); return err },
		func() error { _, err := Rows[float64](answer(t, []string{"a"}, 1<<53+1)); return err },
		func() error { _, err := Rows[Decimal](answer(t, []string{"a"}, "1")); return err },
		func() error { _, err := Rows[string](answer(t, []string{"a"}, Decimal("1"))); return err },
		func() error { _, err := Rows[time.Duration](answer(t, []string{"a"}, 1)); return err },
		func() error { _, err := Rows[int](answer(t, []string{"a", "b"}, 1, 2)); return err },
	} {
		if err := refused(); err == nil {
			t.Error("it is taken")
		}
	}
	if _, err := Rows[int](answer(t, []string{"age"}, nil)); !errors.Is(err, errNull) || !strings.Contains(err.Error(), "column age") {
		t.Error(err)
	}
}

func TestARowIsAStructByTheNamesOfItsColumns(t *testing.T) {
	type Known struct {
		CreatedAt time.Time
	}
	type person struct {
		Name string `json:"name"`
		Age  *int
		Known
		Friends []struct{ Name string }
		hidden  int
	}
	at := time.Unix(1, 0).UTC()
	friends := []map[string]any{{"name": "bob", "more": 1}}
	rows, err := Rows[person](answer(t, []string{"more", "created_at", "age", "name", "friends"}, 1, at, nil, "ann", friends))
	if err != nil {
		t.Fatal(err)
	}
	if p := rows[0]; p.Name != "ann" || p.Age != nil || !p.CreatedAt.Equal(at) || p.Friends[0].Name != "bob" || p.hidden != 0 {
		t.Errorf("%+v", p)
	}
	if _, err := Rows[person](answer(t, []string{"name"}, "ann")); err == nil || !strings.Contains(err.Error(), "Age") {
		t.Error(err)
	}
	all, err := Rows[map[string]any](answer(t, []string{"a", "b"}, 1, nil))
	if err != nil || !reflect.DeepEqual(all, []map[string]any{{"a": int64(1), "b": nil}}) {
		t.Error(all, err)
	}
	node := again[Node](t, map[string]any{"id": 7, "labels": []string{"Person"}, "properties": map[string]any{"age": 3}})
	if !reflect.DeepEqual(node, Node{7, []string{"Person"}, map[string]any{"age": int64(3)}}) {
		t.Errorf("%+v", node)
	}
}

func TestADecimalHasTheDigitsOfItsColumn(t *testing.T) {
	laid := answer(t, []string{"a"}, Decimal("2.5"))
	laid[9] = 2
	if rows, err := Rows[Decimal](laid); err != nil || rows[0] != "2.50" {
		t.Error(rows, err)
	}
}

func TestADocumentLiesTheOneWay(t *testing.T) {
	for _, c := range []struct {
		given string
		laid  []byte
	}{
		{`null`, []byte{0}},
		{`[true, false, "hé"]`, []byte{0x66, 2, 1, 0x35, 104, 0xc3, 0xa9}},
		{`[0, -0, 1, -1, 127, 128]`, append([]byte{0xb6}, 3, 3, 0x13, 1, 0x13, 255, 0x13, 127, 0x23, 128, 0)},
		{`0.50`, []byte{0x34, 48, 46, 53}},
		{`5e1`, []byte{0x13, 50}},
		{`1e21`, append([]byte{0x54}, "1e+21"...)},
		{`-0.00000120`, append([]byte{0xa4}, "-0.0000012"...)},
		{`{"bb": 1, "b": 2, "a": 3, "ab": null}`,
			[]byte{0xc7, 17, 0x15, 97, 0x13, 3, 0x15, 98, 0x13, 2, 0x25, 97, 98, 0, 0x25, 98, 98, 0x13, 1}},
	} {
		laid, err := JSON{json.RawMessage(c.given)}.put(nil)
		if err != nil || !bytes.Equal(laid[4:], c.laid) {
			t.Errorf("%s lies as %v (%v), not %v", c.given, laid, err, c.laid)
		}
	}
	for _, size := range []int{11, 12, 255, 256, 1 << 16} {
		if long := strings.Repeat("x", size); again[any](t, JSON{long}) != long {
			t.Error(size)
		}
	}
	if read := again[any](t, JSON{nil}); read != nil {
		t.Error(read)
	}
	type kept struct {
		Tags []string `json:"tags"`
	}
	if read := again[[]kept](t, []JSON{{kept{[]string{"a"}}}}); read[0].Tags[0] != "a" {
		t.Error(read)
	}
	if read := again[json.RawMessage](t, JSON{map[string]float64{"a": 1.5}}); string(read) != `{"a":1.5}` {
		t.Error(string(read))
	}
}

func TestHalvesAreRead(t *testing.T) {
	for bits, is := range map[uint16]float64{0xc100: -2.5, 1: 0x1p-24, 0xfc00: math.Inf(-1), 0x3c00: 1} {
		if half(bits) != is {
			t.Errorf("%x is read as %v", bits, half(bits))
		}
	}
	if !math.IsNaN(half(0x7c01)) {
		t.Error("NaN")
	}
}

func FuzzAnAnswerIsReadOrRefused(f *testing.F) {
	f.Add([]byte{39, 1, 0, 0, 0, 0x15})
	f.Fuzz(func(_ *testing.T, value []byte) {
		oneRow := []byte{1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0}
		_, _ = Rows[map[string]any](append(oneRow, value...))
	})
}

func TestWhatAClockShowsIsWrittenAndRead(t *testing.T) {
	type all struct {
		D Date
		T TimeOfDay
		L LocalDateTime
		Z ZonedTime
		U UUID
	}
	is := all{Date{2026, 2, 3}, TimeOfDay{4, 5, 6, 7e8}, LocalDateTime{Date{1, 1, 1}, TimeOfDay{Hour: 1}}, ZonedTime{TimeOfDay{}, 1}, UUID{1}}
	said, err := json.Marshal(is)
	if err != nil || !strings.Contains(string(said), `"D":"2026-02-03","T":"04:05:06.7","L":"0001-01-01T01:00:00","Z":"00:00:00+00:00:01"`) {
		t.Fatal(string(said), err)
	}
	var read all
	if err := json.Unmarshal(said, &read); err != nil || read != is {
		t.Error(read, err)
	}
}
