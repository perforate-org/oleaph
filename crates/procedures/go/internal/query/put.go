package query

import (
	"encoding/json"
	"fmt"
	"math"
	"math/big"
	"net/netip"
	"reflect"
	"slices"
	"strings"
	"time"

	"github.com/perforate-org/oleaph-go/internal/layout"
)

// put appends v, a parameter of a query, after its tag.
func put(to []byte, v reflect.Value) ([]byte, error) {
	if !v.IsValid() {
		return append(to, tagNull), nil
	}
	if laid, err, known := putKnown(to, v); known {
		return laid, err
	}
	switch v.Kind() {
	case reflect.Pointer, reflect.Interface:
		return put(to, v.Elem())
	case reflect.Bool:
		if v.Bool() {
			return append(to, tagBool, 1), nil
		}
		return append(to, tagBool, 0), nil
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		return putInt(to, v.Int()), nil
	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		if n := v.Uint(); n > math.MaxInt64 {
			return order.AppendUint64(append(to, tagUint64), n), nil
		}
		return putInt(to, int64(v.Uint())), nil
	case reflect.Float32, reflect.Float64:
		return order.AppendUint64(append(to, tagFloat64), math.Float64bits(v.Float())), nil
	case reflect.String:
		return text(append(to, tagText), v.String()), layout.Text(v.String())
	case reflect.Slice:
		return putList(to, v)
	case reflect.Array:
		if v.Type().ConvertibleTo(uuidType) {
			id := v.Convert(uuidType).Interface().(UUID)
			return append(append(to, tagUUID), id[:]...), nil
		}
		return putList(to, v)
	case reflect.Map:
		return putMap(to, v)
	case reflect.Struct:
		return putStruct(to, v)
	}
	return nil, fmt.Errorf("a query takes no %v", v.Type())
}

// putKnown is [put] of what is of a type that a query has one for.
func putKnown(to []byte, v reflect.Value) (laid []byte, err error, known bool) {
	if !v.CanInterface() {
		return nil, nil, false
	}
	switch is := v.Interface().(type) {
	case Decimal:
		laid, err = putDecimal(to, is)
	case *big.Int:
		if is == nil {
			return append(to, tagNull), nil, true
		}
		laid, err = putBig(to, is)
	case big.Int:
		laid, err = putBig(to, &is)
	case time.Time:
		laid = putMoment(to, is, tagDatetime, tagFarDatetime)
	case ZonedDateTime:
		_, offset := is.Zone()
		laid = putMoment(to, is.Time, tagZonedDatetime, tagFarZonedDatetime)
		laid = order.AppendUint32(laid, uint32(offset))
	case time.Duration:
		laid, err = put(to, reflect.ValueOf(Interval{Time: is}))
	case Interval:
		laid = order.AppendUint32(append(to, tagDuration), uint32(is.Months))
		laid = order.AppendUint64(laid, uint64(is.Time))
	case Date:
		days := is.days()
		if int64(int32(days)) != days {
			return nil, fmt.Errorf("the year %d is too far", is.Year), true
		}
		laid = order.AppendUint32(append(to, tagDate), uint32(days))
	case TimeOfDay:
		laid, err = order.AppendUint64(append(to, tagLocalTime), uint64(is.nanos())), is.check()
	case ZonedTime:
		err = is.check()
		if is.Offset == 0 {
			laid = order.AppendUint64(append(to, tagTime), uint64(is.nanos()))
			break
		}
		laid = order.AppendUint64(append(to, tagZonedTime), uint64(is.nanos()))
		laid = order.AppendUint32(laid, uint32(is.Offset))
	case LocalDateTime:
		laid, err = putMoment(to, is.In(time.UTC), tagLocalDatetime, tagFarLocalDatetime), is.check()
	case netip.Addr:
		laid, err = putBlock(append(to, tagInet), is, is.BitLen())
	case netip.Prefix:
		tag := byte(tagInet)
		if is == is.Masked() {
			tag = tagCidr
		}
		laid, err = putBlock(append(to, tag), is.Addr(), is.Bits())
	case json.RawMessage:
		if is == nil {
			return append(to, tagNull), nil, true
		}
		laid, err = JSON{is}.put(append(to, tagJSON))
	case JSON:
		laid, err = is.put(append(to, tagJSON))
	default:
		return nil, nil, false
	}
	return laid, err, true
}

func putInt(to []byte, n int64) []byte { return order.AppendUint64(append(to, tagInt64), uint64(n)) }

// wide is the integers that one of more than 64 bits may lie as, the narrower first.
var wide = []struct {
	tag    byte
	bits   int
	signed bool
}{
	{tagInt64, 64, true}, {tagUint64, 64, false},
	{tagInt128, 128, true}, {tagUint128, 128, false},
	{tagInt256, 256, true}, {tagUint256, 256, false},
}

func putBig(to []byte, n *big.Int) ([]byte, error) {
	needs := n.BitLen()
	if n.Sign() < 0 {
		needs = new(big.Int).Not(n).BitLen()
	}
	for _, as := range wide {
		room := as.bits
		if as.signed {
			room--
		}
		if needs > room || n.Sign() < 0 && !as.signed {
			continue
		}
		if n.Sign() < 0 {
			n = new(big.Int).Add(n, new(big.Int).Lsh(big.NewInt(1), uint(as.bits)))
		}
		raw := n.FillBytes(make([]byte, as.bits/8))
		slices.Reverse(raw)
		return append(append(to, as.tag), raw...), nil
	}
	return nil, fmt.Errorf("%v does not fit in 256 bits", n)
}

// What the first byte of a decimal says: its sign, how many bytes its units take less one, and its scale
// if that is below 7, which is in the next byte otherwise.
const (
	negative  = 0x80
	scaleNext = 7
)

func putDecimal(to []byte, d Decimal) ([]byte, error) {
	units, scale, err := d.units()
	if err != nil {
		return nil, err
	}
	raw := units.Bytes()
	slices.Reverse(raw)
	if len(raw) == 0 {
		raw = []byte{0}
	}
	head := byte(len(raw)-1)<<3 | byte(min(scale, scaleNext))
	if units.Sign() < 0 {
		head |= negative
	}
	to = append(to, tagDecimal, head)
	if scale >= scaleNext {
		to = append(to, byte(scale))
	}
	return append(to, raw...), nil
}

// putMoment lays out t as nanoseconds after near, or, where 8 bytes do not hold them, as seconds and
// nanoseconds after far.
func putMoment(to []byte, t time.Time, near, far byte) []byte {
	if nanos := t.UnixNano(); time.Unix(0, nanos).Equal(t) {
		return order.AppendUint64(append(to, near), uint64(nanos))
	}
	to = order.AppendUint64(append(to, far), uint64(t.Unix()))
	return order.AppendUint32(to, uint32(t.Nanosecond()))
}

func putBlock(to []byte, addr netip.Addr, bits int) ([]byte, error) {
	if !addr.IsValid() || addr.Zone() != "" || bits < 0 {
		return nil, fmt.Errorf("%v is no address that a query takes", addr)
	}
	version := byte(6)
	if addr.Is4() {
		version = 4
	}
	return append(append(to, byte(bits), version), addr.AsSlice()...), nil
}

func putList(to []byte, v reflect.Value) ([]byte, error) {
	if v.Kind() == reflect.Slice {
		if v.IsNil() {
			return append(to, tagNull), nil
		}
		if v.Type().Elem().Kind() == reflect.Uint8 {
			to = order.AppendUint32(append(to, tagBytes), uint32(v.Len()))
			return append(to, v.Bytes()...), nil
		}
	}
	to = order.AppendUint32(append(to, tagList), uint32(v.Len()))
	var err error
	for i := range v.Len() {
		if to, err = put(to, v.Index(i)); err != nil {
			return nil, err
		}
	}
	return to, nil
}

func putMap(to []byte, v reflect.Value) ([]byte, error) {
	if v.Type().Key().Kind() != reflect.String {
		return nil, fmt.Errorf("a query takes no %v: the fields of a record go by strings", v.Type())
	}
	if v.IsNil() {
		return append(to, tagNull), nil
	}
	names := v.MapKeys()
	slices.SortFunc(names, func(a, b reflect.Value) int { return strings.Compare(a.String(), b.String()) })
	to = order.AppendUint32(append(to, tagRecord), uint32(len(names)))
	for _, name := range names {
		var err error
		if to, err = putField(to, name.String(), v.MapIndex(name)); err != nil {
			return nil, err
		}
	}
	return to, nil
}

func putStruct(to []byte, v reflect.Value) ([]byte, error) {
	fields := fieldsOf(v.Type())
	if len(fields) == 0 {
		return nil, fmt.Errorf("a query takes no %v: it has no fields that others see", v.Type())
	}
	to = order.AppendUint32(append(to, tagRecord), uint32(len(fields)))
	for _, f := range fields {
		var err error
		if to, err = putField(to, f.name, v.FieldByIndex(f.index)); err != nil {
			return nil, err
		}
	}
	return to, nil
}

func putField(to []byte, name string, v reflect.Value) ([]byte, error) {
	to, err := put(text(to, name), v)
	if err != nil {
		return nil, fmt.Errorf("%s: %w", name, err)
	}
	return to, nil
}
