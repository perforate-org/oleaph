package host

import (
	"bytes"
	"math"
	"slices"
	"strconv"
	"time"
)

// Memory is a database of one process, which answers as a shard does.
type Memory struct {
	// Older is the format that the app is to write, unless it is 0: then it is the newest.
	Older uint32
	// held is in the order of the keys, those that have expired among them.
	held []lasting
	// undo is what puts back what the call wrote, the last written last.
	undo []func()
	// call is the one under way: none for a test that reads and writes by itself.
	call *moment
	// errands is those of the calls that are over, and of the one under way.
	errands []Errand
	// buckets is the buckets that were made, by their names.
	buckets map[string]bucketed
	// words is the words that were given, by their names.
	words map[[32]byte]said
}

// A lasting entry is there until the moment ends, if that is not [Lasts].
type lasting struct {
	Entry
	ends uint64
}

// A moment is when a call runs, and what it may do then.
type moment struct {
	at     uint64
	access Access
	caller Caller
}

// Access is what a call may do.
type Access int

// To write, or only to read.
const (
	Writes Access = iota
	Reads
)

// Begin begins a call.
func (m *Memory) Begin(access Access, caller Caller) {
	m.call, m.undo = &moment{millisNow(), access, caller}, nil
}

// End ends the call, and keeps what it wrote.
func (m *Memory) End() { m.call, m.undo = nil, nil }

// Undo ends the call, and keeps nothing that it wrote.
func (m *Memory) Undo() {
	for _, back := range slices.Backward(m.undo) {
		back()
	}
	m.End()
}

// Dump is every entry.
func (m *Memory) Dump() []Entry { return m.Entries(nil, nil, math.MaxUint32, Ascending) }

func millisNow() uint64 { return uint64(max(time.Now().UnixMilli(), 0)) }

func (m *Memory) Now() uint64 {
	if m.call != nil {
		return m.call.at
	}
	return millisNow()
}

func (m *Memory) Get(key []byte) ([]byte, bool) {
	held, ok := m.at(key)
	return bytes.Clone(held.Value), ok
}

func (m *Memory) Put(key, value []byte, millis uint64) bool {
	_, had := m.at(key)
	ends := uint64(Lasts)
	if millis != Lasts {
		ends = m.Now() + millis
	}
	m.set(lasting{Entry{bytes.Clone(key), bytes.Clone(value)}, ends})
	return had
}

func (m *Memory) Take(key []byte) ([]byte, bool) {
	held, ok := m.at(key)
	m.writes()
	if ok {
		m.remove(key)
	}
	return held.Value, ok
}

func (m *Memory) Add(key []byte, by int64) int64 {
	m.writes()
	held, ok := m.at(key)
	var n int64
	if ok {
		var err error
		if n, err = strconv.ParseInt(string(held.Value), 10, 64); err != nil {
			Refuse(NotAnInteger)
		}
	}
	sum := n + by
	if (sum > n) != (by > 0) && by != 0 {
		Refuse(Overflow)
	}
	m.set(lasting{Entry{bytes.Clone(key), strconv.AppendInt(nil, sum, 10)}, held.ends})
	return sum
}

func (m *Memory) Entries(start, end []byte, limit uint32, order Order) []Entry {
	from, _ := m.find(start)
	to := len(m.held)
	if end != nil {
		to, _ = m.find(end)
	}
	within := m.held[from:max(from, to)]
	var found []Entry
	for i := range within {
		if order == Descending {
			i = len(within) - 1 - i
		}
		if uint32(len(found)) == limit {
			break
		}
		if e := within[i]; m.lives(e) {
			found = append(found, Entry{bytes.Clone(e.Key), bytes.Clone(e.Value)})
		}
	}
	return found
}

func (m *Memory) Remove(start, end []byte, limit uint32) uint32 {
	m.writes()
	found := m.Entries(start, end, limit, Ascending)
	for _, e := range found {
		m.remove(e.Key)
	}
	return uint32(len(found))
}

func (m *Memory) Send(errand Errand) {
	m.writes()
	if asked, ok := errand.(DaemonRequest); ok && asked.size() > mostAsked {
		Refuse(TooLarge)
	}
	m.errands = append(m.errands, errand)
	m.undone(func() { m.errands = m.errands[:len(m.errands)-1] })
}

// mostAsked is the most bytes of a request to a daemon.
const mostAsked = 128 << 10

func (r Request) size() int {
	size := len(r.URL) + len(r.Body)
	for _, field := range r.Header {
		size += len(field.Name) + len(field.Value)
	}
	return size
}

// Errands is those that are, taken from the rest, which wait on.
func (m *Memory) Errands(are func(Errand) bool) (taken []Errand) {
	var rest []Errand
	for _, errand := range m.errands {
		if are(errand) {
			taken = append(taken, errand)
		} else {
			rest = append(rest, errand)
		}
	}
	m.errands = rest
	return taken
}

func (m *Memory) Caller() Caller {
	if m.call == nil {
		return Caller{}
	}
	return m.call.caller
}

func (m *Memory) lives(e lasting) bool { return e.ends == Lasts || e.ends > m.Now() }

func (m *Memory) find(key []byte) (int, bool) {
	return slices.BinarySearchFunc(m.held, key, func(e lasting, key []byte) int { return bytes.Compare(e.Key, key) })
}

// at is what key holds, if it does.
func (m *Memory) at(key []byte) (lasting, bool) {
	if i, ok := m.find(key); ok && m.lives(m.held[i]) {
		return m.held[i], true
	}
	return lasting{}, false
}

func (m *Memory) writes() {
	if m.call != nil && m.call.access == Reads {
		Refuse(ReadOnly)
	}
}

func (m *Memory) set(e lasting) {
	m.writes()
	i, had := m.find(e.Key)
	if had {
		was := m.held[i]
		m.held[i] = e
		m.undone(func() { m.held[m.index(was.Key)] = was })
		return
	}
	m.held = slices.Insert(m.held, i, e)
	m.undone(func() {
		i := m.index(e.Key)
		m.held = slices.Delete(m.held, i, i+1)
	})
}

func (m *Memory) remove(key []byte) {
	i := m.index(key)
	was := m.held[i]
	m.held = slices.Delete(m.held, i, i+1)
	m.undone(func() { m.held = slices.Insert(m.held, i, was) })
}

// index is where a key that is there lies.
func (m *Memory) index(key []byte) int {
	i, _ := m.find(key)
	return i
}

// undone has back put back what the call has just written.
func (m *Memory) undone(back func()) {
	if m.call != nil {
		m.undo = append(m.undo, back)
	}
}
