// Package query lays out what is asked of the graph, and reads what it answers, as the packages of the
// other languages do: `crates/access/gql/src/query` is the other side.
package query

import (
	"encoding/binary"
	"errors"
)

// The tag that each type of value lies after: `Value::to_binary_bytes` of leaph-gql has them.
const (
	tagNull             = 0
	tagBool             = 1
	tagInt8             = 2
	tagInt16            = 3
	tagInt32            = 4
	tagInt64            = 5
	tagInt128           = 6
	tagInt256           = 7
	tagUint8            = 8
	tagUint16           = 9
	tagUint32           = 10
	tagUint64           = 11
	tagUint128          = 12
	tagUint256          = 13
	tagFloat16          = 14
	tagFloat32          = 15
	tagFloat64          = 16
	tagDecimal          = 17
	tagText             = 18
	tagBytes            = 19
	tagDate             = 20
	tagTime             = 21
	tagLocalTime        = 22
	tagFarDatetime      = 23
	tagFarLocalDatetime = 24
	tagFarZonedDatetime = 25
	tagZonedTime        = 26
	tagDuration         = 27
	tagList             = 28
	tagRecord           = 30
	tagDatetime         = 35
	tagLocalDatetime    = 36
	tagZonedDatetime    = 37
	tagUUID             = 38
	tagJSON             = 39
	tagInet             = 40
	tagCidr             = 41
)

var order = binary.LittleEndian

// text appends s after its length.
func text(to []byte, s string) []byte {
	return append(order.AppendUint32(to, uint32(len(s))), s...)
}

var errShort = errors.New("the answer ends too early")

// reader reads what lies in an answer, one after another. Past the end it reads zeros, and is short.
type reader struct {
	rest  []byte
	short bool
}

func (r *reader) take(n int) []byte {
	if n < 0 || n > len(r.rest) {
		r.short = true
		r.rest = nil
		return nil
	}
	taken := r.rest[:n:n]
	r.rest = r.rest[n:]
	return taken
}

func (r *reader) byte() byte {
	if b := r.take(1); b != nil {
		return b[0]
	}
	return 0
}

func (r *reader) uint32() uint32 {
	if b := r.take(4); b != nil {
		return order.Uint32(b)
	}
	return 0
}

func (r *reader) int64() int64 {
	if b := r.take(8); b != nil {
		return int64(order.Uint64(b))
	}
	return 0
}

// sized is the bytes that lie after their length.
func (r *reader) sized() []byte { return r.take(int(r.uint32())) }

// count is how many follow, each of at least one byte: no more than there are bytes left.
func (r *reader) count() int {
	n := int(r.uint32())
	if n < 0 || n > len(r.rest) {
		r.short = true
		return 0
	}
	return n
}
