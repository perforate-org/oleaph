package pages

import (
	"slices"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Beside stands for what is kept beside pages, as if it were a page before them.
const Beside = -1

// most is how many pages are remembered at once: 4 MiB of them.
const most = 1024

// Held is what a page holds, up to the zeros it ends in, and the format that it is in.
type Held struct {
	Format uint32
	Bytes  []byte
}

// read is the pages that the call has read or written, by their prefix, so that it asks the database
// for none twice. Nobody else writes them while it runs.
var (
	read  = map[string]map[int64]Held{}
	count int
	// at is the moment they were read: later, some may have expired.
	at uint64
)

// A copied is pages that are being changed, or were and are not written yet.
type copied struct {
	stage Stage
	// before is the slots that hold something in the database.
	before []int64
	now    map[int64]Held
}

// copies stand for what the database holds, by prefix.
var copies = map[string]*copied{}

func known(prefix []byte, slot int64) (Held, bool) {
	if now := host.DB.Now(); now != at {
		forgetRead()
		at = now
	}
	held, ok := read[string(prefix)][slot]
	return held, ok
}

func remember(prefix []byte, slot int64, held Held) {
	if count >= most {
		forgetRead()
	}
	of := read[string(prefix)]
	if of == nil {
		of = map[int64]Held{}
		read[string(prefix)] = of
	}
	if _, had := of[slot]; !had {
		count++
	}
	of[slot] = held
}

// Forget forgets every page, as for another call.
func Forget() {
	forgetRead()
	clear(copies)
}

func forgetRead() {
	clear(read)
	count = 0
}

// slots is those that the copy holds, in order.
func (c *copied) slots() []int64 {
	var slots []int64
	for slot := range c.now {
		slots = append(slots, slot)
	}
	slices.Sort(slots)
	return slots
}
