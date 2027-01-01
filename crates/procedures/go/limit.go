package oleaph

import (
	"encoding/binary"
	"fmt"
	"math"
	"slices"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Limit is how often something may be done.
type Limit struct {
	scope Scope
	held  held[[]byte]
	times int
	// per is in milliseconds.
	per uint64
}

// Taken is whether a [Limit] let something through.
type Taken struct {
	OK bool
	// Left is how many more it would let through now.
	Left int
	// RetryAfter is, where it let nothing through, how long until it would, if nothing else is taken
	// until then.
	RetryAfter time.Duration
}

// NewLimit declares the limit name: something may be done so many times within any stretch of time as
// long as per. Declare it once, in a variable of the package.
//
//	var comments = oleaph.NewLimit("comments", 20, 10*time.Second)
//
//	if taken := comments.Of(user).Take(); !taken.OK {
//		http.Error(w, "too many", http.StatusTooManyRequests)
//	}
//
// It is kept with the app's data, so it holds for all nodes together, and a call that fails has taken
// nothing. For that each take is a write, so a GET cannot take. One that is turned away writes
// nothing.
//
// It never lets more through than it says. One of up to 64 times lets through again at the very moment
// that a take is per old, and one of more may be late by up to a 64th of per.
func NewLimit(name string, times int, per time.Duration) Limit {
	return limitIn(scopeNamed(name), times, per)
}

func limitIn(s Scope, times int, per time.Duration) Limit {
	if times < 1 || times > math.MaxUint32 {
		panic(fmt.Sprintf("oleaph: a limit of %d times", times))
	}
	return Limit{s, heldAs[[]byte](), times, millisOf(per)}
}

// Of is the limit for key: each has its own.
func (l Limit) Of[P Part](key P) Limit {
	l.scope = scopeOf(l.scope, key)
	return l
}

// InPlot is the limit in the plot: all that lies in one plot lies on one shard.
func (l Limit) InPlot[P any](plot P) Limit {
	l.scope = l.scope.in(plot)
	return l
}

// Take takes one, if the limit lets it.
func (l Limit) Take() Taken { return l.TakeN(1) }

// TakeN takes n at once, if the limit lets all of them. It panics if n is more than it ever lets
// through.
func (l Limit) TakeN(n int) Taken {
	if n < 1 || n > l.times {
		panic(fmt.Sprintf("oleaph: %d at once of a limit of %d times", n, l.times))
	}
	now, takes := host.DB.Now(), l.takes()
	left := l.times - counted(takes) - n
	if left < 0 {
		wait := until(takes, l.times-n) + l.per - now
		return Taken{Left: left + n, RetryAfter: time.Duration(wait) * time.Millisecond}
	}
	part := uint64(1)
	if l.times > mostParts {
		part = (l.per + mostParts - 1) / mostParts
	}
	if last := len(takes) - 1; last >= 0 && takes[last].at/part == now/part {
		takes[last] = take{now, takes[last].count + uint32(n)}
	} else {
		takes = append(takes, take{now, uint32(n)})
	}
	l.held.put(l.key(), encoded(takes), []PutOption{func(millis *uint64) { *millis = l.per }})
	return Taken{OK: true, Left: left}
}

// Left is how many it would let through now.
func (l Limit) Left() int { return max(l.times-counted(l.takes()), 0) }

// Clear forgets what was taken, so that it lets all of its times through again: after the right
// password, say.
func (l Limit) Clear() { host.DB.Take(l.key()) }

func (l Limit) key() []byte { return l.scope.keys(layout.ALimit) }

// takes is those that still count, the oldest first.
func (l Limit) takes() []take {
	held, _ := l.held.get(l.key())
	now := host.DB.Now()
	return slices.DeleteFunc(decoded(held), func(t take) bool { return now >= t.at+l.per })
}

// mostParts is so many takes that a limit remembers each by itself. One that lets more through keeps
// them in as many parts of its period.
const mostParts = 64

// A take is those of about the same moment: when the last of them was, by which all of them go.
type take struct {
	at    uint64
	count uint32
}

// takeSize is how many bytes a take is kept in.
const takeSize = 12

func decoded(held []byte) (takes []take) {
	for ; len(held) >= takeSize; held = held[takeSize:] {
		takes = append(takes, take{binary.LittleEndian.Uint64(held), binary.LittleEndian.Uint32(held[8:])})
	}
	return takes
}

func encoded(takes []take) (held []byte) {
	for _, t := range takes {
		held = binary.LittleEndian.AppendUint64(held, t.at)
		held = binary.LittleEndian.AppendUint32(held, t.count)
	}
	return held
}

func counted(takes []take) (sum int) {
	for _, t := range takes {
		sum += int(t.count)
	}
	return sum
}

// until is the moment of the take that has to go for no more than most to count.
func until(takes []take, most int) uint64 {
	count := counted(takes)
	for _, t := range takes {
		if count -= int(t.count); count <= most {
			return t.at
		}
	}
	return 0
}
