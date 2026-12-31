package oleaph

import (
	"bytes"
	"slices"
	"strconv"
)

// memory is a database of one process, which answers as a shard does.
type memory struct {
	held []entry
	// before is what is put back if the call fails, the last written last.
	before []func()
	access access
}

// access is what the call under way may do.
type access int

const (
	writes access = iota
	reads
)

func (m *memory) begin(a access) { m.access, m.before = a, nil }

// undo takes back what was written since begin.
func (m *memory) undo() {
	for _, back := range slices.Backward(m.before) {
		back()
	}
	m.before = nil
}

func (m *memory) find(key []byte) (int, bool) {
	return slices.BinarySearchFunc(m.held, key, func(e entry, key []byte) int { return bytes.Compare(e.key, key) })
}

func (m *memory) get(key []byte) ([]byte, bool) {
	if i, ok := m.find(key); ok {
		return bytes.Clone(m.held[i].value), true
	}
	return nil, false
}

func (m *memory) put(key, value []byte) {
	m.write()
	was, had := m.get(key)
	m.before = append(m.before, func() {
		if had {
			m.set(key, was)
		} else {
			m.remove(key)
		}
	})
	m.set(key, bytes.Clone(value))
}

func (m *memory) take(key []byte) bool {
	m.write()
	was, had := m.get(key)
	if had {
		m.before = append(m.before, func() { m.set(key, was) })
		m.remove(key)
	}
	return had
}

func (m *memory) add(key []byte, by int64) int64 {
	m.write()
	var n int64
	if held, ok := m.get(key); ok {
		var err error
		if n, err = strconv.ParseInt(string(held), 10, 64); err != nil {
			refuse(notAnInteger)
		}
	}
	sum := n + by
	if (sum > n) != (by > 0) && by != 0 {
		refuse(overflow)
	}
	m.put(key, strconv.AppendInt(nil, sum, 10))
	return sum
}

func (m *memory) entries(start, end []byte, limit uint32) []entry {
	from, _ := m.find(start)
	to := len(m.held)
	if end != nil {
		to, _ = m.find(end)
	}
	to = max(from, min(to, from+int(limit)))
	return slices.Clone(m.held[from:to])
}

func (m *memory) write() {
	if m.access == reads {
		refuse(readOnly)
	}
}

func (m *memory) set(key, value []byte) {
	i, ok := m.find(key)
	if !ok {
		m.held = slices.Insert(m.held, i, entry{key: key})
	}
	m.held[i].value = value
}

func (m *memory) remove(key []byte) {
	if i, ok := m.find(key); ok {
		m.held = slices.Delete(m.held, i, i+1)
	}
}
