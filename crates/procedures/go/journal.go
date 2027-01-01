package oleaph

import (
	"fmt"
	"iter"
	"math"
	"slices"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
	"github.com/perforate-org/oleaph-go/internal/records"
)

// Journal is records in the order they came, each with a number: the first is number 0, and no other
// ever has the number of one.
type Journal[V any] struct {
	scope   Scope
	held    held[V]
	keeping keeping
}

// keeping is what of a journal is kept.
type keeping struct {
	// length is how many, the last ones.
	length int
	// millis is for how long, or [host.Lasts].
	millis uint64
}

// JournalOption says what of a journal is kept: all without any.
type JournalOption func(*keeping)

// MaxLength keeps only the last n records.
func MaxLength(n int) JournalOption {
	if n < 0 {
		panic(fmt.Sprintf("oleaph: a journal of at most %d", n))
	}
	return func(k *keeping) { k.length = n }
}

// MaxAge keeps a record for so long. The database frees what older ones took by itself.
func MaxAge(d time.Duration) JournalOption {
	millis := millisOf(d)
	return func(k *keeping) { k.millis = millis }
}

// NewJournal declares the journal name: the messages of a room, the versions of a note, or what was
// done and by whom. Declare it once, in a variable of the package.
//
//	var messages = oleaph.NewJournal[Message]("messages", oleaph.MaxLength(10_000))
//
//	number := messages.Of(room).Append(message)
//	for number, message := range messages.Of(room).Last(50) {
func NewJournal[V any](name string, options ...JournalOption) Journal[V] {
	return journalIn[V](scopeNamed(name), options)
}

func journalIn[V any](s Scope, options []JournalOption) Journal[V] {
	k := keeping{math.MaxInt, host.Lasts}
	for _, option := range options {
		option(&k)
	}
	return Journal[V]{s, heldAs[V](), k}
}

// Of is the journal for key: there is one for each.
func (j Journal[V]) Of[P Part](key P) Journal[V] {
	j.scope = scopeOf(j.scope, key)
	return j
}

// InPlot is the journal in the plot: all that lies in one plot lies on one shard.
func (j Journal[V]) InPlot[P any](plot P) Journal[V] {
	j.scope = j.scope.in(plot)
	return j
}

func (j Journal[V]) records() records.Records { return records.Under(j.scope.keys(layout.AJournal)) }

// released is how many pages one write lets go of at most, beside as many as it took: as in the Rust
// SDK.
const released = 64

// Append adds values at the end, and returns the number of the first, which the others go on from. To
// add many at once takes much less time than to add each by itself.
func (j Journal[V]) Append(values ...V) int {
	kept := make([][]byte, len(values))
	for i, value := range values {
		kept[i] = j.held.bytes(value)
	}
	r, now := j.records(), host.DB.Now()
	s := r.State()
	first := s.Next
	if len(values) == 0 {
		return first
	}
	if grown := r.Append(&s, kept, now, j.keeping.millis); grown > 0 {
		r.Release(s, j.outlived(r, s, now, grown+released))
	} else if j.keeping.millis != host.Lasts {
		// Its last page may expire, and the number with it.
		r.SetState(s)
	}
	return first
}

// Get is the record number, if there was one and it is kept.
func (j Journal[V]) Get(number int) (value V, ok bool) {
	if number < 0 {
		return value, false
	}
	for _, value := range j.between(number, addedTo(number, 1)) {
		return value, true
	}
	return value, false
}

// All is every record with its number, in order.
func (j Journal[V]) All() iter.Seq2[int, V] { return j.From(0) }

// From is the records from number on, in order: what came after the one last seen, say.
func (j Journal[V]) From(number int) iter.Seq2[int, V] { return j.between(max(number, 0), math.MaxInt) }

// Last is the last n records, in order.
func (j Journal[V]) Last(n int) iter.Seq2[int, V] {
	return func(yield func(int, V) bool) {
		j.between(max(j.records().State().Next-max(n, 0), 0), math.MaxInt)(yield)
	}
}

// chunk is how many records are read at a time to go backward.
const chunk = 64

// Before is the records before number, the last first: what came before the ones that are shown, say.
func (j Journal[V]) Before(number int) iter.Seq2[int, V] {
	type record struct {
		number int
		value  V
	}
	return func(yield func(int, V) bool) {
		s := j.records().State()
		first := j.first(s)
		for end := min(number, s.Next); end > first; end -= chunk {
			var read []record
			for number, value := range j.between(max(end-chunk, 0), end) {
				read = append(read, record{number, value})
			}
			if len(read) == 0 {
				// None before one that is no longer kept is.
				return
			}
			for _, r := range slices.Backward(read) {
				if !yield(r.number, r.value) {
					return
				}
			}
		}
	}
}

// Clear takes every record out. The next one's number goes on from theirs.
func (j Journal[V]) Clear() { j.records().Clear() }

// Delete removes the journal, as if there had never been one: it takes no space, and the next record
// is number 0.
func (j Journal[V]) Delete() { j.records().Erase() }

// between is the records from the number start up to end.
func (j Journal[V]) between(start, end int) iter.Seq2[int, V] {
	return func(yield func(int, V) bool) {
		r, now := j.records(), host.DB.Now()
		s := r.State()
		start, end := max(start, j.first(s)), min(end, s.Next)
		if start >= end {
			return
		}
		for walk := r.From(s, start); ; {
			kept, number, came, ok := walk.Step(end)
			if !ok {
				return
			}
			if j.lives(came, now) && !yield(number, j.held.read(j.scope.path, kept)) {
				return
			}
		}
	}
}

// first is the number of the first record to be read, of those there are.
func (j Journal[V]) first(s records.State) int { return max(s.Next-j.keeping.length, 0) }

// lives says whether a record that came at came is still to be read at now.
func (j Journal[V]) lives(came, now uint64) bool {
	return j.keeping.millis == host.Lasts || came+j.keeping.millis > now
}

// outlived is the first page that has a record to keep, or that comes after most that have none.
func (j Journal[V]) outlived(r records.Records, s records.State, now uint64, most uint32) uint32 {
	first, start := j.first(s), s.Start
	for gone := uint32(0); gone < most && start < s.End-1; gone++ {
		next, last, ok := r.Page(start)
		switch {
		case !ok:
			start = r.Living(start, s.End)
		case next <= first || !j.lives(last, now):
			start++
		default:
			return start
		}
	}
	return start
}

// addedTo is n and by, or the most there is.
func addedTo(n, by int) int {
	if n > math.MaxInt-by {
		return math.MaxInt
	}
	return n + by
}
