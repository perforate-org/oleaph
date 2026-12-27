package main

import (
	"fmt"
	"slices"
)

// reading is what a read of a list showed, and when it began.
type reading struct {
	at   int64
	seen []int
}

// Lost names the appends the database said it made, and that the last read
// of their list, begun after they ended, does not show.
func Lost(events []Event[Act]) (lost []string) {
	last := lastReads(events)
	for _, e := range events {
		if e.Outcome != Done {
			continue
		}
		for _, act := range e.Steps {
			if read := last[act.Key]; act.Change && e.Return < read.at && !slices.Contains(read.seen, act.Number) {
				lost = append(lost, fmt.Sprintf("%s: %d", act.Key, act.Number))
			}
		}
	}
	return lost
}

// lastReads are the last of those made along with a write, which see the
// newest through any door: a transaction that only reads may be shown an
// old state.
func lastReads(events []Event[Act]) map[string]reading {
	last := map[string]reading{}
	for _, e := range events {
		if e.Outcome != Done || !slices.ContainsFunc(e.Steps, func(act Act) bool { return act.Change }) {
			continue
		}
		for _, act := range e.Steps {
			if !act.Change && e.Call >= last[act.Key].at {
				last[act.Key] = reading{e.Call, act.Seen}
			}
		}
	}
	return last
}
