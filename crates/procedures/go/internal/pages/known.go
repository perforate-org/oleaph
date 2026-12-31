package pages

import "github.com/perforate-org/oleaph-go/internal/host"

// extent stands for what is kept beside pages, as if it were a page before them.
const extent = -1

// most is how many pages are remembered at once: 4 MiB of them.
const most = 1024

// read is the pages that the call has read or written, by their prefix, so that it asks the database
// for none twice. Nobody else writes them while it runs.
var (
	read  = map[string]map[int64][]byte{}
	count int
	// at is the moment they were read: later, some may have expired.
	at uint64
)

func known(prefix []byte, page int64) ([]byte, bool) {
	if now := host.DB.Now(); now != at {
		Forget()
		at = now
	}
	held, ok := read[string(prefix)][page]
	return held, ok
}

func remember(prefix []byte, page int64, held []byte) {
	if count >= most {
		Forget()
	}
	of := read[string(prefix)]
	if of == nil {
		of = map[int64][]byte{}
		read[string(prefix)] = of
	}
	if _, had := of[page]; !had {
		count++
	}
	of[page] = held
}

// Forget forgets every page: what is dropped, or was written and is undone.
func Forget() {
	clear(read)
	count = 0
}
