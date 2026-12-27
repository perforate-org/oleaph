package main

import (
	"fmt"
	"math/rand"
	"strconv"
	"strings"
)

// Across drives transactions over keys of several shards with `oleaph
// client`, a process for each transaction.
func Across(clients []*Client, h *History[Act], stop <-chan struct{}) {
	each(clients, stop, func(c *Client, r *rand.Rand, turn int) {
		var acts []Act
		for _, slot := range r.Perm(4)[:1+r.Intn(3)] {
			key := fmt.Sprintf("t%d-%d", slot*3, turn/40)
			// A read, a read and a write after it, which tells the judge what
			// it wrote over, or now and then a write alone.
			kind := r.Intn(8)
			if kind < 7 {
				acts = append(acts, Act{Key: key})
			}
			if kind > 2 {
				acts = append(acts, Act{Key: key, Change: true, Number: c.number(turn, slot)})
			}
		}
		c.across(h, acts)
	})
}

func (c *Client) across(h *History[Act], acts []Act) Outcome {
	var operations []string
	for _, act := range acts {
		if act.Change {
			operations = append(operations, "put", act.Key, strconv.Itoa(act.Number))
		} else {
			operations = append(operations, "get", act.Key)
		}
		operations = append(operations, c.cluster.Stands.home(act.Key)...)
	}
	event := Event[Act]{Client: c.ID, Call: now()}
	out, err := c.cluster.Transact(c.ID, operations, 2*c.cluster.Stands.patience())
	event.Return = now()
	event.Outcome = outcome(out, acts)
	event.Steps = acts
	if event.Outcome != Done {
		c.say(fmt.Errorf("client: %v: %s", err, lastLine(out)))
	}
	h.Record(event)
	return event.Outcome
}

func lastLine(out string) string {
	lines := strings.Split(strings.TrimSpace(out), "\n")
	return lines[len(lines)-1]
}

// outcome reads what `oleaph client` printed into the acts.
func outcome(out string, acts []Act) Outcome {
	last := lastLine(out)
	if strings.HasPrefix(last, "aborted") {
		return Failed
	}
	if !strings.HasPrefix(last, "committed at") {
		return Unknown
	}
	lines := strings.Split(out, "\n")
	for i := range acts {
		if acts[i].Change {
			continue
		}
		key, value, ok := strings.Cut(lines[0], " = ")
		lines = lines[1:]
		if !ok || key != acts[i].Key {
			return Unknown
		}
		acts[i].Seen = []int{}
		if number, err := strconv.Atoi(value); err == nil {
			acts[i].Seen = []int{number}
		}
	}
	return Done
}

// LastRegisters reads every register of the history once more.
func LastRegisters(c *Client, h *History[Act]) {
	seen := map[string]bool{}
	for _, e := range h.Events() {
		for _, act := range e.Steps {
			if !seen[act.Key] {
				seen[act.Key] = true
				insist(func() Outcome { return c.across(h, []Act{{Key: act.Key}}) })
			}
		}
	}
}
