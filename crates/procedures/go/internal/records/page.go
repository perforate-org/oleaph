package records

import (
	"encoding/binary"
	"slices"

	"github.com/perforate-org/oleaph-go/internal/pages"
)

const (
	// head is how many bytes of a page are before its body.
	head = 36
	// room is how many its body is filled up to.
	room = pages.Size - head
	// longest is how many bytes a page is taken to have whose end is zeros that are not kept.
	longest = 16 << 20
)

// A page of records. Its places are bytes of the page, its head among them.
type page struct {
	// format is that of the records that begin in it, to their ends.
	format uint32
	bytes  []byte
	// first is the number of the first record that begins in it, and next the one after the last's.
	first, next int
	// times is how often a change had it written again.
	times uint16
	// begins is where the first does.
	begins int
	// came is when the first came, and last when the last did.
	came, last uint64
}

func newPage(format uint32, first int) *page {
	return &page{format: format, bytes: make([]byte, head, pages.Size), first: first, next: first, begins: head}
}

// decode is the page that held, without the zeros it ends in, encodes: nil if it holds none.
func decode(held pages.Held) *page {
	if len(held.Bytes) == 0 {
		return nil
	}
	all := filled(held.Bytes, head)
	little := binary.LittleEndian
	first := int(little.Uint64(all))
	return &page{
		format: held.Format,
		bytes:  filled(all, min(head+int(little.Uint32(all[16:])), max(len(all), longest))),
		first:  first,
		next:   first + int(little.Uint16(all[8:])),
		times:  little.Uint16(all[10:]),
		begins: head + int(little.Uint32(all[12:])),
		came:   little.Uint64(all[20:]),
		last:   little.Uint64(all[28:]),
	}
}

// filled is held with the zeros that it lacks of length bytes.
func filled(held []byte, length int) []byte {
	if lacks := length - len(held); lacks > 0 {
		return append(slices.Clip(held), make([]byte, lacks)...)
	}
	return held
}

// writable is p in bytes of its own.
func (p *page) writable() *page {
	if p != nil {
		p.bytes = append(make([]byte, 0, max(pages.Size, len(p.bytes))), p.bytes...)
	}
	return p
}

func (p *page) encode() pages.Held {
	little := binary.LittleEndian
	little.PutUint64(p.bytes, uint64(p.first))
	little.PutUint16(p.bytes[8:], uint16(p.next-p.first))
	little.PutUint16(p.bytes[10:], p.times)
	little.PutUint32(p.bytes[12:], uint32(p.begins-head))
	little.PutUint32(p.bytes[16:], uint32(len(p.bytes)-head))
	little.PutUint64(p.bytes[20:], p.came)
	little.PutUint64(p.bytes[28:], p.last)
	return pages.Held{Format: p.format, Bytes: p.bytes}
}

// blank says whether nothing is in it.
func (p *page) blank() bool { return p.next == p.first && len(p.bytes) == head }

// begin is the bytes before those of a record of length bytes that comes at now.
func (p *page) begin(length int, now uint64) []byte {
	after := uint64(0)
	// The first record says nothing of the one before the page.
	if p.next > p.first {
		after = max(p.last, now) - p.last
	}
	return binary.AppendUvarint(binary.AppendUvarint(make([]byte, 0, 2*binary.MaxVarintLen64), uint64(length)), after)
}

// runsOn is how many more pages a record of length bytes takes that comes at now and begins in this one:
// not ok if there is no room for its beginning.
func (p *page) runsOn(length int, now uint64) (more int, ok bool) {
	at := len(p.bytes) + len(p.begin(length, now))
	return (max(at+length-pages.Size, 0) + room - 1) / room, at <= pages.Size
}

// add adds the record held, which comes at now and for whose beginning there is room, and returns what of
// it is left for the pages after.
func (p *page) add(held []byte, now uint64) (rest []byte) {
	part := min(len(held), pages.Size-len(p.bytes)-len(p.begin(len(held), now)))
	p.addPart(held[:part], len(held), now)
	return held[part:]
}

// addPart adds a record of length bytes that came at came, of which part is to lie in this page, however
// long that is.
func (p *page) addPart(part []byte, length int, came uint64) {
	begin := p.begin(length, came)
	if p.next == p.first {
		p.begins, p.came = len(p.bytes), came
	}
	p.next++
	p.last = max(p.last, came)
	p.bytes = append(append(p.bytes, begin...), part...)
}

// runOn has the page, which is new, begin with rest of a record, and returns what is left.
func (p *page) runOn(rest []byte) []byte {
	part := min(len(rest), room)
	p.startWith(rest[:part])
	return rest[part:]
}

// startWith has the page, which is new, begin with part of a record.
func (p *page) startWith(part []byte) {
	p.bytes = append(p.bytes, part...)
	p.begins = len(p.bytes)
}

// anew is the page that is to hold its records in the format: so far only the end of the one before.
func (p *page) anew(format uint32) *page {
	now := newPage(format, p.first)
	now.times = p.times + 1
	now.startWith(p.bytes[head:p.begins])
	return now
}

// afterPart is the same page with part as the end of the record before.
func (p *page) afterPart(part []byte) *page {
	now := *p
	now.times++
	now.bytes = make([]byte, head, head+len(part)+len(p.bytes)-p.begins)
	now.startWith(part)
	now.bytes = append(now.bytes, p.bytes[p.begins:]...)
	return &now
}
