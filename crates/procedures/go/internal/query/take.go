package query

import (
	jsonv2 "encoding/json/v2"
	"errors"
	"fmt"
	"math"
	"math/big"
	"net/netip"
	"reflect"
	"slices"
	"strconv"
	"time"
)

// taking reads the values of an answer into Go's.
type taking struct {
	reader
	// scale is how many digits after the point a decimal in the column has at least.
	scale int
}

var errNull = errors.New("it is NULL")

// into reads the next value into v.
func (r *taking) into(v reflect.Value) error {
	tag := r.byte()
	if tag == tagNull {
		switch v.Kind() {
		case reflect.Pointer, reflect.Interface, reflect.Slice, reflect.Map:
			v.SetZero()
			return nil
		}
		return fmt.Errorf("%w: a *%v holds that", errNull, v.Type())
	}
	for v.Kind() == reflect.Pointer {
		v.Set(reflect.New(v.Type().Elem()))
		v = v.Elem()
	}
	switch {
	case v.Kind() == reflect.Interface && v.NumMethod() == 0:
		held, err := r.any(tag)
		if v.SetZero(); held != nil {
			v.Set(reflect.ValueOf(held))
		}
		return err
	case tag == tagList && v.Kind() == reflect.Slice:
		n := r.count()
		v.Set(reflect.MakeSlice(v.Type(), n, n))
		for i := range n {
			if err := r.into(v.Index(i)); err != nil {
				return fmt.Errorf("[%d]: %w", i, err)
			}
		}
		return nil
	case tag == tagRecord && v.Kind() == reflect.Struct:
		return r.record(v)
	case tag == tagRecord && v.Kind() == reflect.Map && v.Type().Key().Kind() == reflect.String:
		n := r.count()
		v.Set(reflect.MakeMapWithSize(v.Type(), n))
		for range n {
			name := string(r.sized())
			held := reflect.New(v.Type().Elem()).Elem()
			if err := r.into(held); err != nil {
				return fmt.Errorf("%s: %w", name, err)
			}
			v.SetMapIndex(reflect.ValueOf(name).Convert(v.Type().Key()), held)
		}
		return nil
	case tag == tagJSON:
		said, err := r.document()
		if err != nil {
			return err
		}
		return jsonv2.Unmarshal(said, v.Addr().Interface())
	}
	held, err := r.any(tag)
	if err != nil {
		return err
	}
	return assign(v, held)
}

// record reads a record into the fields of v by their names: it may have others.
func (r *taking) record(v reflect.Value) error {
	n := r.count()
	names := make([]string, 0, n)
	rests := make([][]byte, 0, n)
	for range n {
		names = append(names, string(r.sized()))
		rests = append(rests, r.rest)
		if err := r.skip(); err != nil {
			return err
		}
	}
	for _, f := range fieldsOf(v.Type()) {
		at := f.place(names)
		if at < 0 {
			return fmt.Errorf("there is no %s", f.name)
		}
		one := &taking{reader: reader{rest: rests[at]}}
		if err := one.into(v.FieldByIndex(f.index)); err != nil {
			return fmt.Errorf("%s: %w", f.name, err)
		}
	}
	return nil
}

func (r *taking) skip() error {
	_, err := r.any(r.byte())
	return err
}

func (r *taking) document() ([]byte, error) {
	return written(&reader{rest: r.sized()}, nil)
}

// any is the value after tag, as the type of Go that is nearest to its own.
func (r *taking) any(tag byte) (held any, err error) {
	defer func() {
		if err == nil && r.short {
			err = errShort
		}
	}()
	switch tag {
	case tagNull:
		return nil, nil
	case tagBool:
		return r.byte() != 0, nil
	case tagInt8:
		return int64(int8(r.byte())), nil
	case tagInt16:
		return int64(int16(r.uint16())), nil
	case tagInt32:
		return int64(int32(r.uint32())), nil
	case tagInt64:
		return r.int64(), nil
	case tagUint8:
		return int64(r.byte()), nil
	case tagUint16:
		return int64(r.uint16()), nil
	case tagUint32:
		return int64(r.uint32()), nil
	case tagUint64:
		return uint64(r.int64()), nil
	case tagInt128, tagInt256, tagUint128, tagUint256:
		return r.big(tag), nil
	case tagFloat16:
		return half(r.uint16()), nil
	case tagFloat32:
		return float64(math.Float32frombits(r.uint32())), nil
	case tagFloat64:
		return math.Float64frombits(uint64(r.int64())), nil
	case tagDecimal:
		return r.decimal(), nil
	case tagText:
		return string(r.sized()), nil
	case tagBytes:
		return slices.Clone(r.sized()), nil
	case tagUUID:
		var id UUID
		copy(id[:], r.take(len(id)))
		return id, nil
	case tagInet, tagCidr:
		return r.block()
	case tagJSON:
		said, err := r.document()
		if err != nil {
			return nil, err
		}
		err = jsonv2.Unmarshal(said, &held)
		return held, err
	case tagList:
		list := make([]any, r.count())
		for i := range list {
			if list[i], err = r.any(r.byte()); err != nil {
				return nil, err
			}
		}
		return list, nil
	case tagRecord:
		n := r.count()
		record := make(map[string]any, n)
		for range n {
			name := string(r.sized())
			if record[name], err = r.any(r.byte()); err != nil {
				return nil, err
			}
		}
		return record, nil
	}
	return r.temporal(tag)
}

// temporal is the date, the time or the duration after tag.
func (r *taking) temporal(tag byte) (any, error) {
	switch tag {
	case tagDate:
		return dayAfter(int64(int32(r.uint32()))), nil
	case tagLocalTime:
		return shownAt(r.int64()), nil
	case tagTime:
		return ZonedTime{TimeOfDay: shownAt(r.int64())}, nil
	case tagZonedTime:
		return ZonedTime{shownAt(r.int64()), int(int32(r.uint32()))}, nil
	case tagDatetime:
		return time.Unix(0, r.int64()).UTC(), nil
	case tagFarDatetime:
		return r.far(), nil
	case tagLocalDatetime:
		return LocalDateTimeOf(time.Unix(0, r.int64()).UTC()), nil
	case tagFarLocalDatetime:
		return LocalDateTimeOf(r.far()), nil
	case tagZonedDatetime:
		return r.zoned(time.Unix(0, r.int64())), nil
	case tagFarZonedDatetime:
		return r.zoned(r.far()), nil
	case tagDuration:
		months, span := int32(r.uint32()), time.Duration(r.int64())
		if months == 0 {
			return span, nil
		}
		return Interval{months, span}, nil
	}
	return nil, fmt.Errorf("a value of a type unknown here, %d", tag)
}

func (r *taking) far() time.Time {
	seconds := r.int64()
	return time.Unix(seconds, int64(r.uint32())).UTC()
}

func (r *taking) zoned(t time.Time) time.Time {
	offset := int(int32(r.uint32()))
	if offset == 0 {
		return t.UTC()
	}
	return t.In(time.FixedZone("", offset))
}

func (r *reader) uint16() uint16 {
	if b := r.take(2); b != nil {
		return order.Uint16(b)
	}
	return 0
}

func (r *reader) big(tag byte) *big.Int {
	size := 16
	if tag == tagInt256 || tag == tagUint256 {
		size = 32
	}
	raw := slices.Clone(r.take(size))
	slices.Reverse(raw)
	n := new(big.Int).SetBytes(raw)
	if signed := tag == tagInt128 || tag == tagInt256; signed && len(raw) > 0 && raw[0]&0x80 != 0 {
		n.Sub(n, new(big.Int).Lsh(big.NewInt(1), uint(8*size)))
	}
	return n
}

// half is the float of 16 bits.
func half(bits uint16) float64 {
	sign, exponent, part := 1.0, int(bits>>10&0x1f), float64(bits&0x3ff)
	if bits>>15 == 1 {
		sign = -1
	}
	switch exponent {
	case 0:
		return sign * math.Ldexp(part, -24)
	case 0x1f:
		if part != 0 {
			return math.NaN()
		}
		return math.Inf(int(sign))
	}
	return sign * math.Ldexp(part+1024, exponent-25)
}

func (r *taking) decimal() Decimal {
	head := r.byte()
	scale := int(head & scaleNext)
	if scale == scaleNext {
		scale = int(r.byte())
	}
	raw := slices.Clone(r.take(int(head>>3&0xf) + 1))
	slices.Reverse(raw)
	units := new(big.Int).SetBytes(raw)
	if head&negative != 0 {
		units.Neg(units)
	}
	return decimalOf(units, scale, r.scale)
}

func (r *taking) block() (any, error) {
	bits, version := int(r.byte()), r.byte()
	size := 16
	if version == 4 {
		size = 4
	}
	addr, ok := netip.AddrFromSlice(r.take(size))
	if !ok {
		return nil, errShort
	}
	return netip.PrefixFrom(addr, bits), nil
}

// assign gives v what is held, of the types that [taking.any] has.
func assign(v reflect.Value, held any) error {
	from := reflect.ValueOf(held)
	if from.Type() == v.Type() {
		v.Set(from)
		return nil
	}
	fits := false
	switch is := held.(type) {
	case bool:
		if fits = v.Kind() == reflect.Bool; fits {
			v.SetBool(is)
		}
	case string:
		if fits = v.Kind() == reflect.String && v.Type() != reflect.TypeFor[Decimal](); fits {
			v.SetString(is)
		}
	case []byte:
		if fits = v.Kind() == reflect.Slice && v.Type().Elem().Kind() == reflect.Uint8; fits {
			v.SetBytes(is)
		}
	case int64:
		fits = assignInt(v, big.NewInt(is))
	case uint64:
		fits = assignInt(v, new(big.Int).SetUint64(is))
	case *big.Int:
		fits = assignInt(v, is)
	case float64:
		if fits = v.CanFloat(); fits {
			v.SetFloat(is)
		}
	case Decimal:
		if fits = v.CanFloat(); fits {
			near, _ := strconv.ParseFloat(string(is), 64)
			v.SetFloat(near)
		}
	case UUID:
		if fits = v.Kind() == reflect.Array && from.CanConvert(v.Type()); fits {
			v.Set(from.Convert(v.Type()))
		}
	case netip.Prefix:
		if fits = v.Type() == reflect.TypeFor[netip.Addr]() && is.IsSingleIP(); fits {
			v.Set(reflect.ValueOf(is.Addr()))
		}
	case time.Time:
		if fits = v.Type() == reflect.TypeFor[ZonedDateTime](); fits {
			v.Set(reflect.ValueOf(ZonedDateTime{is}))
		}
	case time.Duration:
		if fits = v.Type() == reflect.TypeFor[Interval](); fits {
			v.Set(reflect.ValueOf(Interval{Time: is}))
		}
	}
	if !fits {
		return fmt.Errorf("it is %s, which %v does not hold", what(held), v.Type())
	}
	return nil
}

// assignInt gives v the integer, and says whether v holds it as it is.
func assignInt(v reflect.Value, n *big.Int) bool {
	switch {
	case v.Type() == reflect.TypeFor[time.Duration]():
		return false
	case v.CanInt() && n.IsInt64() && !v.OverflowInt(n.Int64()):
		v.SetInt(n.Int64())
	case v.CanUint() && n.IsUint64() && !v.OverflowUint(n.Uint64()):
		v.SetUint(n.Uint64())
	case v.CanFloat():
		near, exact := new(big.Float).SetInt(n).Float64()
		if exact != big.Exact || v.OverflowFloat(near) || v.Kind() == reflect.Float32 && float64(float32(near)) != near {
			return false
		}
		v.SetFloat(near)
	case v.Type() == reflect.TypeFor[big.Int]():
		v.Set(reflect.ValueOf(n).Elem())
	case v.Type() == reflect.TypeFor[Decimal]():
		v.SetString(n.String())
	default:
		return false
	}
	return true
}

// what is held, for a person: not itself, which may be long or secret.
func what(held any) string {
	switch held.(type) {
	case int64, uint64, *big.Int:
		return "an integer"
	case float64:
		return "a float"
	case string:
		return "text"
	case []byte:
		return "bytes"
	case []any:
		return "a list"
	case map[string]any:
		return "a record"
	case time.Time:
		return "a datetime"
	case time.Duration, Interval:
		return "a duration"
	case netip.Prefix:
		return "a network, or an address in one"
	}
	return fmt.Sprintf("a %s", reflect.TypeOf(held).Name())
}
