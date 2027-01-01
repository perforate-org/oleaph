package oleaph

import (
	"iter"

	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Set is things, each once and in order.
type Set[T any] struct {
	scope Scope
	items Map[T, struct{}]
}

// NewSet declares the set name. Declare it once, in a variable of the package. An item is what a key
// of a [Map] may be:
//
//	var likes = oleaph.NewSet[string]("likes")
//
//	likes.Of(post).Add(user) // whether they did not like it before
func NewSet[T any](name string) Set[T] { return setIn[T](scopeNamed(name)) }

func setIn[T any](s Scope) Set[T] {
	items := mapUnder[T, struct{}](s.keys(layout.ASet))
	items.held = held[struct{}]{layout.Empty{}}
	return Set[T]{s, items}
}

// Of is the set for key: there is one for each, and an empty one takes no space.
func (s Set[T]) Of[P Part](key P) Set[T] { return s.at(scopeOf(s.scope, key)) }

// InPlot is the set in the plot: all that lies in one plot lies on one shard.
func (s Set[T]) InPlot[P any](plot P) Set[T] { return s.at(s.scope.in(plot)) }

func (s Set[T]) at(scope Scope) Set[T] {
	s.scope, s.items.prefix = scope, scope.keys(layout.ASet)
	return s
}

// Add puts item in the set, and says whether it was not there before.
func (s Set[T]) Add(item T) bool { return !s.items.held.put(s.items.at(item), struct{}{}, nil) }

// Has says whether item is in the set.
func (s Set[T]) Has(item T) bool {
	_, ok := s.items.Get(item)
	return ok
}

// Delete takes item out of the set, and says whether it was there.
func (s Set[T]) Delete(item T) bool { return s.items.Delete(item) }

// All is every item, in order.
func (s Set[T]) All() iter.Seq[T] { return keysOf(s.items.All()) }

// Backward is every item, the last first.
func (s Set[T]) Backward() iter.Seq[T] { return keysOf(s.items.Backward()) }

// From is the items from item on, in order.
func (s Set[T]) From(item T) iter.Seq[T] { return keysOf(s.items.From(item)) }

// Before is the items before item, the last first.
func (s Set[T]) Before(item T) iter.Seq[T] { return keysOf(s.items.Before(item)) }

// Under is the items that begin with first, in order: see [Map.Under].
func (s Set[T]) Under[P any](first P) iter.Seq[T] { return keysOf(s.items.Under(first)) }

// Clear takes every item out, and returns how many there were.
func (s Set[T]) Clear() int { return s.items.Clear() }

func keysOf[K, V any](entries iter.Seq2[K, V]) iter.Seq[K] {
	return func(yield func(K) bool) {
		for key := range entries {
			if !yield(key) {
				return
			}
		}
	}
}
