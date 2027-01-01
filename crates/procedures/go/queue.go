package oleaph

import (
	"fmt"
	"math"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Queue is values in line, added at the end and taken from the front.
type Queue[V any] struct {
	scope Scope
	held  held[V]
}

// NewQueue declares the queue name: the players that wait for a match, or requests to deal with in
// order. Declare it once, in a variable of the package.
//
//	var waiting = oleaph.NewQueue[string]("waiting")
//
//	waiting.Of(game).Push(player)
func NewQueue[V any](name string) Queue[V] { return queueIn[V](scopeNamed(name)) }

func queueIn[V any](s Scope) Queue[V] { return Queue[V]{s, heldAs[V]()} }

// Of is the queue for key: there is one for each, and an empty one takes no space.
func (q Queue[V]) Of[P Part](key P) Queue[V] { return Queue[V]{scopeOf(q.scope, key), q.held} }

// InPlot is the queue in the plot: all that lies in one plot lies on one shard.
func (q Queue[V]) InPlot[P any](plot P) Queue[V] { return Queue[V]{q.scope.in(plot), q.held} }

func (q Queue[V]) records() recorded[V] { return recordedAt(q.scope.keys(layout.AQueue), q.held) }

// Len is how many values are in it.
func (q Queue[V]) Len() int {
	s := q.records().State()
	return s.Next - s.Head
}

// Push adds values at the end. To add many at once takes much less time than to add each by itself.
func (q Queue[V]) Push(values ...V) {
	if len(values) == 0 {
		return
	}
	r := q.records()
	s, format := r.State(), r.format()
	// Nobody asks when a value came, so that is not told apart.
	if r.Append(&s, format, r.laid(values, format), 0, host.Lasts) > 0 {
		r.SetState(s, format)
	}
}

// Peek is the value at the front, which stays there, and whether there is one.
func (q Queue[V]) Peek() (value V, ok bool) {
	r := q.records()
	front, ok := r.Front(r.State()).Step(math.MaxInt)
	if ok {
		value = r.value(front)
	}
	return value, ok
}

// Pop takes the value at the front, and says whether there was one.
func (q Queue[V]) Pop() (value V, ok bool) {
	for _, value := range q.PopN(1) {
		return value, true
	}
	return value, false
}

// PopN takes the first n values, or as many as there are, in order.
func (q Queue[V]) PopN(n int) []V {
	if n < 0 {
		panic(fmt.Sprintf("oleaph: %d values of a queue", n))
	}
	r := q.records()
	s := r.State()
	front, end := r.Front(s), addedTo(s.Head, n)
	var taken []V
	for {
		record, ok := front.Step(end)
		if !ok {
			break
		}
		taken = append(taken, r.value(record))
	}
	if len(taken) == 0 {
		return nil
	}
	if page, more := front.HeadAt(&s); more {
		r.Release(s, r.format(), page)
	} else {
		r.Erase()
	}
	return taken
}

// Clear takes every value out.
func (q Queue[V]) Clear() { q.records().Erase() }
