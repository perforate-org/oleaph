// Package pages keeps bytes in pages, each under a key of its own: crates/procedures/guest/src/area/pages.rs
// says how.
package pages

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"math"
	"slices"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Size is how many bytes a page is.
const Size = 4096

// Together is how many pages lie on one shard, as `TOGETHER` of oleaph-data says: 16 MiB of them.
const Together = 4096

// laidOut is which layout the pages, and what is kept beside them, are in: the first byte of the latter.
const laidOut = 1

// Stage is how far what is done with a copy of pages is: see [Pages.Change].
type Stage int

const (
	// Uncopied is that there is none.
	Uncopied Stage = iota
	// Changing is that it is being changed.
	Changing
	// Changed is that it is as it is to be, and may be written.
	Changed
)

// Pages is the pages under a prefix. What it gives is not to be written to.
type Pages struct{ prefix []byte }

// Under is the pages whose keys begin with prefix.
func Under(prefix []byte) Pages { return Pages{prefix} }

// Extent is what is kept beside the pages, under the bare prefix, as [Pages.SetExtent] had it.
func (p Pages) Extent() []byte {
	held := p.Get(Beside).Bytes
	if len(held) == 0 {
		return nil
	}
	if held[0] != laidOut {
		panic(fmt.Sprintf("oleaph: it is kept in layout %d, which this version of the SDK does not know", held[0]))
	}
	return held[1:]
}

// SetExtent has held be kept beside the pages.
func (p Pages) SetExtent(held Held) {
	if held.Bytes = bytes.TrimRight(held.Bytes, "\x00"); len(held.Bytes) > 0 {
		held.Bytes = append([]byte{laidOut}, held.Bytes...)
	}
	p.Put(Beside, held, host.Lasts)
}

// Get is what a page holds, or what is kept [Beside] them.
func (p Pages) Get(slot int64) Held {
	if copy := copies[string(p.prefix)]; copy != nil {
		if held, ok := copy.now[slot]; ok {
			return held
		}
		return Held{Format: layout.FirstFormat}
	}
	held, ok := known(p.prefix, slot)
	if !ok {
		kept, _ := host.DB.Get(p.key(slot))
		held = unmarked(kept)
		remember(p.prefix, slot, held)
	}
	return held
}

// Put has a page hold held, which is not to be written to again, for so many milliseconds or for
// [host.Lasts].
func (p Pages) Put(slot int64, held Held, millis uint64) {
	held.Bytes = bytes.TrimRight(held.Bytes, "\x00")
	if copy := copies[string(p.prefix)]; copy != nil {
		copy.now[slot] = held
		return
	}
	if len(held.Bytes) == 0 {
		host.DB.Take(p.key(slot))
	} else {
		host.DB.Put(p.key(slot), layout.Mark(held.Format, held.Bytes), millis)
	}
	remember(p.prefix, slot, held)
}

// First is the first page from start up to end that holds anything, or else end.
func (p Pages) First(start, end uint32) uint32 {
	if start < end {
		for _, found := range host.DB.Entries(p.key(int64(start)), p.key(int64(end)), 1, host.Ascending) {
			return binary.BigEndian.Uint32(found.Key[len(p.prefix):])
		}
	}
	return end
}

// Drop drops the pages from start up to end.
func (p Pages) Drop(start, end uint32) {
	if start >= end {
		return
	}
	if copy := copies[string(p.prefix)]; copy != nil {
		for slot := range copy.now {
			if slot >= int64(start) && slot < int64(end) {
				delete(copy.now, slot)
			}
		}
		return
	}
	host.DB.Remove(p.key(int64(start)), p.key(int64(end)), math.MaxUint32)
	forgetRead()
}

// Change has change be made of a copy of the pages, which then stands for what the database holds until
// [Pages.WriteCopy]. Where it panics, all is as before.
func (p Pages) Change(change func()) {
	end := slices.Clone(p.prefix)
	// The prefix ends in the byte of a structure, which is never the last there is.
	end[len(end)-1]++
	all := &copied{stage: Changing, now: map[int64]Held{}}
	for _, entry := range host.DB.Entries(p.prefix, end, math.MaxUint32, host.Ascending) {
		slot := int64(Beside)
		if page := entry.Key[len(p.prefix):]; len(page) > 0 {
			slot = int64(binary.BigEndian.Uint32(page))
		}
		all.now[slot] = unmarked(entry.Value)
	}
	all.before = all.slots()
	copies[string(p.prefix)] = all
	defer func() {
		if all.stage == Changing {
			delete(copies, string(p.prefix))
		}
	}()
	change()
	all.stage = Changed
}

// Stage is how far a [Pages.Change] is.
func (p Pages) Stage() Stage {
	if copy := copies[string(p.prefix)]; copy != nil {
		return copy.stage
	}
	return Uncopied
}

// WriteCopy has the database hold what the copy does, all of it in the format.
func (p Pages) WriteCopy(format uint32) {
	copy := copies[string(p.prefix)]
	if copy == nil {
		return
	}
	delete(copies, string(p.prefix))
	for _, slot := range copy.before {
		if _, stays := copy.now[slot]; !stays {
			p.Put(slot, Held{Format: format}, host.Lasts)
		}
	}
	for _, slot := range copy.slots() {
		p.Put(slot, Held{format, copy.now[slot].Bytes}, host.Lasts)
	}
}

func (p Pages) key(slot int64) []byte {
	if slot == Beside {
		return p.prefix
	}
	return binary.BigEndian.AppendUint32(slices.Clip(p.prefix), uint32(slot))
}

func unmarked(kept []byte) Held {
	format, held, err := layout.Unmark(kept)
	if err != nil {
		host.Refuse(fmt.Sprintf("a page is malformed: %v", err))
	}
	return Held{format, held}
}
