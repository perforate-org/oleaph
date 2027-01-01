package query

import (
	"bytes"
	"cmp"
	"encoding/json/jsontext"
	jsonv2 "encoding/json/v2"
	"errors"
	"fmt"
	"math"
	"slices"
	"strconv"
	"strings"
)

// What the lower half of the first byte of a value in a document says that it is.
const (
	jsonNull    = 0
	jsonFalse   = 1
	jsonTrue    = 2
	jsonInteger = 3
	jsonDecimal = 4
	jsonText    = 5
	jsonArray   = 6
	jsonObject  = 7
)

// short is the most bytes whose number fits in the upper half of that byte. The ones above it say that
// the number is in the next 1, 2 or 4 bytes.
const short = 11

// put lays out the document as leaph-gql keeps it: equal ones lie alike.
func (j JSON) put(to []byte) ([]byte, error) {
	said, err := jsonv2.Marshal(j.Of)
	if err != nil {
		return nil, err
	}
	laid, err := document(jsontext.NewDecoder(bytes.NewReader(said)))
	return append(order.AppendUint32(to, uint32(len(laid))), laid...), err
}

// document lays out the next value of from.
func document(from *jsontext.Decoder) ([]byte, error) {
	token, err := from.ReadToken()
	if err != nil {
		return nil, err
	}
	switch token.Kind() {
	case 'n':
		return headed(jsonNull, nil), nil
	case 'f':
		return headed(jsonFalse, nil), nil
	case 't':
		return headed(jsonTrue, nil), nil
	case '"':
		return headed(jsonText, []byte(token.String())), nil
	case '0':
		return numeral(token.String()), nil
	case '[':
		var held []byte
		for from.PeekKind() != ']' {
			one, err := document(from)
			if err != nil {
				return nil, err
			}
			held = append(held, one...)
		}
		_, err := from.ReadToken()
		return headed(jsonArray, held), err
	default:
		return object(from)
	}
}

// object lays out the fields that follow, the shorter key first, and of two as long the lesser.
func object(from *jsontext.Decoder) ([]byte, error) {
	type field struct{ key, value []byte }
	var fields []field
	for from.PeekKind() != '}' {
		key, err := document(from)
		if err != nil {
			return nil, err
		}
		value, err := document(from)
		if err != nil {
			return nil, err
		}
		fields = append(fields, field{key, value})
	}
	slices.SortFunc(fields, func(a, b field) int {
		return cmp.Or(cmp.Compare(len(a.key), len(b.key)), bytes.Compare(a.key, b.key))
	})
	var held []byte
	for _, f := range fields {
		held = append(append(held, f.key...), f.value...)
	}
	_, err := from.ReadToken()
	return headed(jsonObject, held), err
}

// numeral lays out an integer of 64 bits in as few bytes as it fits, and another number as [spelt].
func numeral(said string) []byte {
	said = spelt(said)
	whole, err := strconv.ParseInt(said, 10, 64)
	if err != nil {
		return headed(jsonDecimal, []byte(said))
	}
	raw := order.AppendUint64(nil, uint64(whole))
	least := 0
	for least < 8 && whole != whole<<(64-8*least)>>(64-8*least) {
		least++
	}
	return headed(jsonInteger, raw[:least])
}

// A number is written without an exponent if it has at most so many digits before its point, and at most
// so many zeros after it before the first other digit, as in JavaScript.
const (
	mostWhole = 21
	mostZeros = 6
)

// spelt writes a number of JSON the one way that a document has it: with all of its digits, but no zeros
// that say nothing.
func spelt(said string) string {
	unsigned, below := strings.CutPrefix(said, "-")
	unsigned, exponent, _ := strings.Cut(strings.ToLower(unsigned), "e")
	whole, part, _ := strings.Cut(unsigned, ".")
	digits := strings.TrimLeft(whole+part, "0")
	power, _ := strconv.Atoi(exponent)
	power += len(whole) - (len(whole+part) - len(digits))
	digits = strings.TrimRight(digits, "0")
	if digits == "" {
		return "0"
	}
	sign := ""
	if below {
		sign = "-"
	}
	switch {
	case power >= 1 && power <= mostWhole && len(digits) > power:
		return sign + digits[:power] + "." + digits[power:]
	case power >= 1 && power <= mostWhole:
		return sign + digits + strings.Repeat("0", power-len(digits))
	case power <= 0 && power > -mostZeros:
		return sign + "0." + strings.Repeat("0", -power) + digits
	}
	if len(digits) > 1 {
		digits = digits[:1] + "." + digits[1:]
	}
	return fmt.Sprintf("%s%se%+d", sign, digits, power-1)
}

func headed(kind byte, held []byte) []byte {
	var head []byte
	switch n := len(held); {
	case n <= short:
		head = []byte{kind | byte(n)<<4}
	case n <= math.MaxUint8:
		head = []byte{kind | (short+1)<<4, byte(n)}
	case n <= math.MaxUint16:
		head = order.AppendUint16([]byte{kind | (short+2)<<4}, uint16(n))
	default:
		head = order.AppendUint32([]byte{kind | (short+3)<<4}, uint32(n))
	}
	return append(head, held...)
}

var errDocument = errors.New("a JSON document that is none")

// written writes the next value of r as text.
func written(r *reader, to []byte) ([]byte, error) {
	head := r.byte()
	n := int(head >> 4)
	switch n {
	case short + 1:
		n = int(r.byte())
	case short + 2:
		if b := r.take(2); b != nil {
			n = int(order.Uint16(b))
		}
	case short + 3:
		n = int(r.uint32())
	}
	held := &reader{rest: r.take(n)}
	if r.short {
		return nil, errShort
	}
	var err error
	switch head & 0xf {
	case jsonNull:
		return append(to, "null"...), nil
	case jsonFalse:
		return append(to, "false"...), nil
	case jsonTrue:
		return append(to, "true"...), nil
	case jsonInteger:
		if n > 8 {
			return nil, errDocument
		}
		var raw [8]byte
		copy(raw[:], held.rest)
		unused := 64 - 8*n
		return strconv.AppendInt(to, int64(order.Uint64(raw[:]))<<unused>>unused, 10), nil
	case jsonDecimal:
		return append(to, held.rest...), nil
	case jsonText:
		return jsontext.AppendQuote(to, held.rest)
	case jsonArray:
		to = append(to, '[')
		for first := true; len(held.rest) > 0; first = false {
			if !first {
				to = append(to, ',')
			}
			if to, err = written(held, to); err != nil {
				return nil, err
			}
		}
		return append(to, ']'), nil
	case jsonObject:
		to = append(to, '{')
		for first := true; len(held.rest) > 0; first = false {
			if !first {
				to = append(to, ',')
			}
			if to, err = written(held, to); err != nil {
				return nil, err
			}
			if to, err = written(held, append(to, ':')); err != nil {
				return nil, err
			}
		}
		return append(to, '}'), nil
	}
	return nil, errDocument
}
