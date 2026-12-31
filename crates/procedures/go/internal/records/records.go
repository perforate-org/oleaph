// Package records keeps records in the order they came, one after another over pages: laid out as
// crates/procedures/guest/src/kept/records.rs and records/page.rs say.
package records

import (
	"encoding/binary"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/pages"
)

// Records is the records under a prefix.
type Records struct{ pages pages.Pages }

// Under is the records whose pages' keys begin with prefix.
func Under(prefix []byte) Records { return Records{pages.Under(prefix)} }

// State is what is known of records beside their pages.
type State struct {
	// Start is the first page there is, and End the one after the last. Those that expired may be
	// among them.
	Start, End uint32
	// Next is the number after the last record's.
	Next int
	// Head is the number of a queue's first record, and At its place in the first page.
	Head, At int
}

// State reads it.
func (r Records) State() State {
	var held [26]byte
	copy(held[:], r.pages.Extent())
	little := binary.LittleEndian
	s := State{
		Start: little.Uint32(held[4:]),
		End:   little.Uint32(held[:]),
		Next:  int(little.Uint64(held[8:])),
		Head:  int(little.Uint64(held[16:])),
		At:    int(little.Uint16(held[24:])),
	}
	if s.End > s.Start {
		// A record that took no new page is told of by the last alone.
		if last := r.page(s.End - 1); last != nil {
			s.Next = last.next
		}
	}
	return s
}

// SetState has s be kept.
func (r Records) SetState(s State) {
	held := make([]byte, 0, 26)
	little := binary.LittleEndian
	held = little.AppendUint32(held, s.End)
	held = little.AppendUint32(held, s.Start)
	held = little.AppendUint64(held, uint64(s.Next))
	held = little.AppendUint64(held, uint64(s.Head))
	held = little.AppendUint16(held, uint16(s.At))
	r.pages.SetExtent(held)
}

// page is the page at, unless it expired.
func (r Records) page(at uint32) *page { return decode(r.pages.Get(at)) }

// Living is the first page from start up to end that has not expired, or else end.
func (r Records) Living(start, end uint32) uint32 { return r.pages.First(start, end) }

// Page is the number after the last record that begins in the page at, and when that came: not ok if
// the page expired.
func (r Records) Page(at uint32) (next int, last uint64, ok bool) {
	if p := r.page(at); p != nil {
		return p.next, p.last, true
	}
	return 0, 0, false
}

// Append adds records, which come at now, after the last one of s, and returns how many pages that
// took. Those it writes are kept for so many milliseconds, or for [host.Lasts].
func (r Records) Append(s *State, records [][]byte, now, millis uint64) uint32 {
	had, at := s.End, s.End
	var p *page
	if s.End > s.Start {
		if p = r.page(s.End - 1).writable(); p != nil {
			at--
		}
	}
	if p == nil {
		p = newPage(s.Next)
	}
	turn := func() {
		if at == ^uint32(0) {
			host.Refuse("there is no room for more records")
		}
		r.pages.Put(at, p.encode(), millis)
		at++
		p = newPage(s.Next)
	}
	for _, record := range records {
		rest, ok := p.add(record, now)
		if !ok {
			turn()
			rest, _ = p.add(record, now)
		}
		s.Next++
		for len(rest) > 0 {
			turn()
			rest = p.runOn(rest)
		}
	}
	r.pages.Put(at, p.encode(), millis)
	s.End = at + 1
	return s.End - had
}

// Release lets go of the pages before start, and keeps s.
func (r Records) Release(s State, start uint32) {
	from := s.Start
	s.Start = start
	r.SetState(s)
	r.pages.Drop(from, start)
}

// Erase lets go of every record and of their numbers, so that nothing is left.
func (r Records) Erase() {
	s := r.State()
	r.SetState(State{})
	r.pages.Drop(s.Start, s.End)
}

// Clear lets go of every record.
func (r Records) Clear() {
	s := r.State()
	s.Head, s.At = s.Next, 0
	r.Release(s, s.End)
}

// Front is the records from the first of a queue on.
func (r Records) Front(s State) *Walk {
	w := r.walk(s.Start, s.End)
	if w.page != nil {
		w.number, w.at = s.Head, s.At+head
	}
	return w
}

// From is the records from number on, or from the first there is after it.
func (r Records) From(s State, number int) *Walk {
	first := s.End
	if s.End > s.Start {
		first = r.find(s, number)
	}
	return r.walk(first, s.End).skipTo(number)
}

// find is the page in which the record number begins: as Records::find of the Rust SDK looks for it.
func (r Records) find(s State, number int) uint32 {
	low, high := 0, int(s.End)-1
	before, end := 0, s.Next
	for looks := 0; max(low, int(s.Start)) < high; looks++ {
		least := max(low, int(s.Start))
		at := (least + high - 1) / 2
		if looks < 3 || looks%2 == 0 {
			evenly := low + (number-before)*(high-low)/max(end-before, 1)
			at = min(max(evenly, least), high-1)
		}
		switch p := r.page(uint32(at)); {
		case p == nil:
			low = at + 1
		case number < p.first:
			high, end = at, p.first
		case number < p.next:
			return uint32(at)
		default:
			low, before = at+1, p.next
		}
	}
	return uint32(high)
}
