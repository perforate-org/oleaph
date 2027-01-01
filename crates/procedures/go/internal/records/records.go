// Package records keeps records in the order they came, one after another over pages: laid out as
// crates/procedures/guest/src/kept/records.rs and records/page.rs say.
package records

import (
	"encoding/binary"
	"fmt"
	"math"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
	"github.com/perforate-org/oleaph-go/internal/pages"
)

// Records is the records under a prefix.
type Records struct {
	pages pages.Pages
	kept  Formats
}

// Formats says in which formats records may be kept.
type Formats interface {
	// At is the format of what is written as the app writes the one given.
	At(writing uint32) uint32
	// Anew is a record that is in a format, in another.
	Anew(held []byte, from, to uint32) ([]byte, error)
}

// Under is the records whose pages' keys begin with prefix.
func Under(prefix []byte, kept Formats) Records { return Records{pages.Under(prefix), kept} }

// State is what is known of records beside their pages.
type State struct {
	// Start is the first page there is, and End the one after the last. Those that expired may be
	// among them.
	Start, End uint32
	// Next is the number after the last record's.
	Next int
	// Head is the number of a queue's first record, and at its place in the first page.
	Head, at int
	// times is how often that page had been written again then: later, the record is looked for.
	times uint16
}

// State reads it.
func (r Records) State() State {
	var held [30]byte
	copy(held[:], r.pages.Extent())
	little := binary.LittleEndian
	s := State{
		Start: little.Uint32(held[4:]),
		End:   little.Uint32(held[:]),
		Next:  int(little.Uint64(held[8:])),
		Head:  int(little.Uint64(held[16:])),
		at:    int(little.Uint32(held[24:])),
		times: little.Uint16(held[28:]),
	}
	if s.End > s.Start {
		// A record that took no new page is told of by the last alone.
		if last := r.page(s.End - 1); last != nil {
			s.Next = last.next
		}
	}
	return s
}

// SetState has s be kept, in the format.
func (r Records) SetState(s State, format uint32) {
	held := make([]byte, 0, 30)
	little := binary.LittleEndian
	held = little.AppendUint32(held, s.End)
	held = little.AppendUint32(held, s.Start)
	held = little.AppendUint64(held, uint64(s.Next))
	held = little.AppendUint64(held, uint64(s.Head))
	held = little.AppendUint32(held, uint32(s.at))
	held = little.AppendUint16(held, s.times)
	r.pages.SetExtent(pages.Held{Format: format, Bytes: held})
}

// page is the page at, unless it expired.
func (r Records) page(at uint32) *page { return decode(r.pages.Get(int64(at))) }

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

// Append adds records, which are in the format and come at now, after the last one of s, and returns how
// many pages that took. Those it writes are kept for so many milliseconds, or for [host.Lasts].
func (r Records) Append(s *State, format uint32, records [][]byte, now, millis uint64) uint32 {
	had, at := s.End, s.End
	p := newPage(format, s.Next)
	if s.End > s.Start {
		if last := r.page(s.End - 1); last != nil {
			at--
			if p = last.writable(); p.format != format {
				// No record runs on past the last page, so that one is all.
				p, _ = r.anew(at, last, format)
			}
		}
	}
	turnTo := func(next uint32) {
		if !p.blank() {
			r.pages.Put(int64(at), p.encode(), millis)
		}
		at, p = next, newPage(format, p.next)
	}
	for _, record := range records {
		if begins := begins(p, at, len(record), now); begins != at {
			turnTo(begins)
		}
		for rest := p.add(record, now); len(rest) > 0; rest = p.runOn(rest) {
			turnTo(at + 1)
		}
		s.Next++
	}
	r.pages.Put(int64(at), p.encode(), millis)
	s.End = at + 1
	return s.End - had
}

// begins is the page in which a record of length bytes is to begin that comes at now after those of p,
// which lies at at: one from which it does not run on past the pages that lie together.
func begins(p *page, at uint32, length int, now uint64) uint32 {
	fits := func(at uint32, more int) bool { return int(at%pages.Together)+more < pages.Together }
	if more, ok := p.runsOn(length, now); ok && fits(at, more) {
		return at
	}
	more, _ := newPage(p.format, p.next).runsOn(length, now)
	if !fits(0, more) {
		host.Refuse(fmt.Sprintf("a record of %d bytes is too long: one is of less than 16 MiB", length))
	}
	next := at + 1
	if !fits(next, more) {
		next += pages.Together - next%pages.Together
	}
	if next <= at || next > math.MaxUint32-pages.Together {
		host.Refuse("there is no room for more records")
	}
	return next
}

// Rewrite has what slot holds be in the format of what is written as the app writes the one given. A
// record keeps its number, and lies in the pages that it did: kept/records/rewritten.rs of the Rust SDK
// says how.
func (r Records) Rewrite(slot int64, writing uint32) {
	held, format := r.pages.Get(slot), r.kept.At(writing)
	if held.Format == format {
		return
	}
	if slot == pages.Beside {
		r.pages.Put(slot, pages.Held{Format: format, Bytes: held.Bytes}, host.Lasts)
		return
	}
	if was := decode(held); was != nil {
		now, after := r.anew(uint32(slot), was, format)
		r.pages.Put(slot, now.encode(), host.Lasts)
		for i, more := range after {
			r.pages.Put(slot+1+int64(i), more.encode(), host.Lasts)
		}
	}
}

// anew is p, which lies at at, with its records in the format, and the pages after it that hold the rest
// of its last one.
func (r Records) anew(at uint32, p *page, format uint32) (now *page, after []*page) {
	now = p.anew(format)
	for walk := r.walk(at, at-at%pages.Together+pages.Together); ; {
		record, ok := walk.Step(p.next)
		if !ok {
			return now, after
		}
		held, err := r.kept.Anew(record.Bytes, record.Format, format)
		if err != nil {
			host.Refuse(fmt.Sprintf("record %d: %v", record.Number, err))
		}
		parts := divided(held, record.lies)
		now.addPart(parts[0], len(held), record.Came)
		// Only the last record goes on in others.
		for i, part := range parts[1:] {
			after = append(after, r.page(at+1+uint32(i)).afterPart(part))
		}
	}
}

// divided is held in as many parts as lies has, each as large a part of it as that says.
func divided(held []byte, lies []int) [][]byte {
	all := 0
	for _, length := range lies {
		all += length
	}
	parts := make([][]byte, len(lies))
	before, from := 0, 0
	for i, length := range lies {
		before += length
		end := len(held)
		if i < len(lies)-1 {
			end = len(held) * before / max(all, 1)
		}
		parts[i], from = held[from:end], end
	}
	return parts
}

// Release lets go of the pages before start, and keeps s, in the format.
func (r Records) Release(s State, format, start uint32) {
	from := s.Start
	s.Start = start
	r.SetState(s, format)
	r.pages.Drop(from, start)
}

// Erase lets go of every record and of their numbers, so that nothing is left.
func (r Records) Erase() {
	s := r.State()
	r.SetState(State{}, layout.FirstFormat)
	r.pages.Drop(s.Start, s.End)
}

// Clear lets go of every record, and keeps the number after theirs, in the format.
func (r Records) Clear(format uint32) {
	s := r.State()
	s.Head, s.at, s.times = s.Next, 0, 0
	r.Release(s, format, s.End)
}

// Front is the records from the first of a queue on.
func (r Records) Front(s State) *Walk {
	w := r.walk(s.Start, s.End)
	if w.page == nil || w.page.times != s.times {
		return w.skipTo(s.Head)
	}
	w.number, w.at = s.Head, s.at+head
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
		// It may have expired, or hold nothing as the records before it end too near to where those pages
		// end that lie together.
		found, p := at, r.page(uint32(at))
		if p == nil {
			if found = int(r.Living(uint32(at+1), uint32(high))); found < high {
				p = r.page(uint32(found))
			}
		}
		first, next := end, end
		if p != nil {
			first, next = p.first, p.next
		}
		switch {
		case number < first:
			high, end = at, first
		case number < next:
			return uint32(found)
		default:
			low, before = found+1, next
		}
	}
	return uint32(high)
}
