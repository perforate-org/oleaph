package records

import (
	"encoding/binary"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Walk is the records from a place on, read one after another.
type Walk struct {
	pages Records
	// after is the page after the one at hand, and end the one after the last.
	after, end uint32
	page       *page
	// at is where the next record is in the page, and number its number.
	at, number int
	// before is when the record before it in the page came, or for the first when that did.
	before uint64
}

func (r Records) walk(start, end uint32) *Walk {
	w := &Walk{pages: r, after: start, end: end}
	w.turn()
	w.settle()
	return w
}

// HeadAt has s say that its first record is the next one, and returns its page: not ok if there is none.
func (w *Walk) HeadAt(s *State) (page uint32, ok bool) {
	if w.page == nil {
		return 0, false
	}
	s.Head, s.at, s.times = w.number, w.at-head, w.page.times
	return w.after - 1, true
}

func (w *Walk) skipTo(number int) *Walk {
	for w.page != nil && w.number < number {
		for to := min(number, w.page.next); w.number < to; w.number++ {
			length := w.begun()
			w.at += length
		}
		w.settle()
	}
	return w
}

// Record is one as it is read.
type Record struct {
	Number int
	// Came is when it came.
	Came uint64
	// Format is the one that its bytes are in.
	Format uint32
	Bytes  []byte
	// lies is how many of them lie in each page.
	lies []int
}

// Step is the next record, if its number is before end.
func (w *Walk) Step(end int) (r Record, ok bool) {
	if w.page == nil || w.number >= end {
		return r, false
	}
	length := w.begun()
	r = Record{Number: w.number, Came: w.before, Format: w.page.format}
	w.number++
	part := w.page.bytes[w.at:min(w.at+length, len(w.page.bytes))]
	w.at += len(part)
	r.lies = []int{len(part)}
	r.Bytes = append(make([]byte, 0, min(length, longest)), part...)
	for len(r.Bytes) < length {
		if w.turn(); w.page == nil {
			host.Refuse("a record ends too soon")
		}
		part := w.page.bytes[head:min(head+length-len(r.Bytes), w.page.begins)]
		r.lies = append(r.lies, len(part))
		r.Bytes = append(r.Bytes, part...)
	}
	w.settle()
	return r, true
}

// begun reads what the next record begins with, and goes on to its bytes: how many it has.
func (w *Walk) begun() int {
	length := w.varint()
	w.before += w.varint()
	return int(length)
}

func (w *Walk) varint() uint64 {
	n, read := binary.Uvarint(w.page.bytes[w.at:])
	if read <= 0 {
		host.Refuse("a page of records is malformed")
	}
	w.at += read
	return n
}

// settle turns pages until the next record begins in the one at hand.
func (w *Walk) settle() {
	for w.page != nil && w.number >= w.page.next {
		w.turn()
	}
}

// turn turns to the next page there is.
func (w *Walk) turn() {
	w.page = nil
	for w.page == nil && w.after < w.end {
		if w.page = w.pages.page(w.after); w.page == nil {
			w.after = w.pages.Living(w.after, w.end)
		} else {
			w.after++
		}
	}
	if w.page != nil {
		w.number, w.at, w.before = w.page.first, w.page.begins, w.page.came
	}
}
