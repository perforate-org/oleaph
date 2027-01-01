// Package host is the database that a call runs in: a shard's, or one in memory.
package host

// Entry is a key and what it holds, as the database keeps them.
type Entry struct{ Key, Value []byte }

// Order is the order that entries come in, by key.
type Order int

// The first key first, or the last.
const (
	Ascending Order = iota
	Descending
)

// Lasts is how long a value is kept that does not expire.
const Lasts = 0

// Database is what a call reads and writes. It panics with a [*Refused] where it refuses. A range is
// the keys from start up to end, or to the last if end is nil.
type Database interface {
	// Now is the moment of the call, in milliseconds since the Unix epoch.
	Now() uint64
	Get(key []byte) ([]byte, bool)
	// Put sets key to value, for so many milliseconds, or for [Lasts], and says whether it held one.
	Put(key, value []byte, millis uint64) bool
	Take(key []byte) ([]byte, bool)
	// Add adds by to the integer that key holds in decimal, zero if there is none: the sum.
	Add(key []byte, by int64) int64
	// Entries is the first limit entries of a range, in order.
	Entries(start, end []byte, limit uint32, order Order) []Entry
	// Remove removes the first limit entries of a range: how many there were.
	Remove(start, end []byte, limit uint32) uint32
	// Send has the errand done once the call applies.
	Send(errand Errand)
	// Caller is who the call is from.
	Caller() Caller
	// Ask is what the graph answers to a frame of the package query, as eyes see it, or a [*GraphError].
	Ask(frame []byte, eyes Eyes) ([]byte, error)
	// Search is the best passages of the values of a range, one of each value at most.
	Search(query string, start, end []byte, limit uint32) []Hit
	// Writing is the format that the app is to write its data in, and whether that is not its newest.
	Writing() (format uint32, older bool)
	Objects
	Words
}
