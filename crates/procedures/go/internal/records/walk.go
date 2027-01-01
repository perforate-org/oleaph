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

// Place is the page of the next record and its place in the body there, if there is one.
func (w *Walk) Place() (page uint32, at int, ok bool) {
	if w.page == nil {
		return 0, 0, false
	}
	return w.after - 1, w.at - head, true
}

// Number is the next record's.
func (w *Walk) Number() int { return w.number }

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

// Step is the next record, with its number and when it came, if its number is before end.
func (w *Walk) Step(end int) (held []byte, number int, came uint64, ok bool) {
	if w.page == nil || w.number >= end {
		return nil, 0, 0, false
	}
	length := w.begun()
	number, came = w.number, w.before
	w.number++
	held = make([]byte, 0, length)
	if part := w.page.bytes[w.at:w.page.end]; len(part) >= length {
		held = append(held, part[:length]...)
		w.at += length
	} else {
		held = append(held, part...)
		for len(held) < length {
			w.turn()
			if w.page == nil {
				host.Refuse("a record ends too soon")
			}
			held = append(held, w.page.bytes[head:min(head+length-len(held), w.page.begins)]...)
		}
	}
	w.settle()
	return held, number, came, true
}

// begun reads what the next record begins with, and goes on to its bytes: how many it has.
func (w *Walk) begun() int {
	length := w.varint()
	w.before += w.varint()
	return int(length)
}

func (w *Walk) varint() uint64 {
	n, read := binary.Uvarint(w.page.bytes[w.at:w.page.end])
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
