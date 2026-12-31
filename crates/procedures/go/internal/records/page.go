package records

import (
	"encoding/binary"

	"github.com/perforate-org/oleaph-go/internal/pages"
)

// head is how many bytes of a page are before its body.
const head = 30

// A page of records. Its places are bytes of the page, its head among them.
type page struct {
	bytes []byte
	// first is the number of the first record that begins in it, and next the one after the last's.
	first, next int
	// begins is where the first does, and end where the last ends.
	begins, end int
	// came is when the first came, and last when the last did.
	came, last uint64
}

func newPage(first int) *page {
	return &page{bytes: make([]byte, pages.Size), first: first, next: first, begins: head, end: head}
}

// decode is the page that held, without the zeros it ends in, encodes: nil if it holds none.
func decode(held []byte) *page {
	if len(held) == 0 {
		return nil
	}
	if len(held) < head {
		held = whole(held)
	}
	little := binary.LittleEndian
	first := int(little.Uint64(held))
	p := &page{
		bytes:  held,
		first:  first,
		next:   first + int(little.Uint16(held[8:])),
		begins: head + int(little.Uint16(held[10:])),
		end:    head + int(little.Uint16(held[12:])),
		came:   little.Uint64(held[14:]),
		last:   little.Uint64(held[22:]),
	}
	if len(held) < p.end {
		p.bytes = whole(held)
	}
	return p
}

// whole is a copy of held with the zeros that a page ends in.
func whole(held []byte) []byte {
	all := make([]byte, pages.Size)
	copy(all, held)
	return all
}

// writable is p in bytes of its own.
func (p *page) writable() *page {
	if p != nil {
		p.bytes = whole(p.bytes)
	}
	return p
}

func (p *page) encode() []byte {
	little := binary.LittleEndian
	little.PutUint64(p.bytes, uint64(p.first))
	little.PutUint16(p.bytes[8:], uint16(p.next-p.first))
	little.PutUint16(p.bytes[10:], uint16(p.begins-head))
	little.PutUint16(p.bytes[12:], uint16(p.end-head))
	little.PutUint64(p.bytes[14:], p.came)
	little.PutUint64(p.bytes[22:], p.last)
	return p.bytes[:p.end]
}

// add adds the record held, which comes at now, and returns what of it is left for the pages after:
// not ok if there is no room even for its beginning.
func (p *page) add(held []byte, now uint64) (rest []byte, ok bool) {
	last, after := max(p.last, now), uint64(0)
	if p.next > p.first {
		after = last - p.last
	}
	var begun [2 * binary.MaxVarintLen64]byte
	begin := binary.AppendUvarint(binary.AppendUvarint(begun[:0], uint64(len(held))), after)
	if p.end+len(begin) > pages.Size {
		return nil, false
	}
	if p.next == p.first {
		p.begins, p.came = p.end, last
	}
	p.next++
	p.last = last
	p.end += copy(p.bytes[p.end:], begin)
	return p.fill(held), true
}

// runOn has the page, which is new, begin with rest of a record, and returns what is left.
func (p *page) runOn(rest []byte) []byte {
	left := p.fill(rest)
	p.begins = p.end
	return left
}

func (p *page) fill(held []byte) []byte {
	n := copy(p.bytes[p.end:], held)
	p.end += n
	return held[n:]
}
