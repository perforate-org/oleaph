package main

import (
	"fmt"
	"math/rand"
	"time"

	"github.com/anishathalye/porcupine"
)

// Verb is what a step does to its key.
type Verb int

const (
	// Read reads the key.
	Read Verb = iota
	// Write puts a value nobody else writes.
	Write
	// Swap writes, and reads what stood there before.
	Swap
)

// Touch is one command on one key that holds one value. "" is no value.
type Touch struct {
	Key     string
	Verb    Verb
	Written string
	Seen    string
}

func (t Touch) command() []string {
	switch t.Verb {
	case Read:
		return []string{"GET", t.Key}
	case Write:
		return []string{"SET", t.Key, t.Written}
	default:
		return []string{"SET", t.Key, t.Written, "GET"}
	}
}

// Registers drives single keys: the promise is that each behaves as if one
// copy of it existed, whichever door is asked. A door that is sure to show
// only its own writes makes that good for keys it alone is asked for, and
// for the others where the asker writes too.
func Registers(clients []*Client, h *History[Touch], stop <-chan struct{}) {
	each(clients, stop, func(c *Client, r *rand.Rand, turn int) {
		if c.connected() == nil {
			return
		}
		touch := Touch{
			// Keys come and go, so that the check of each stays small and
			// new ones meet every fault.
			Key:     fmt.Sprintf("r%d-%d", turn/200, r.Intn(3)),
			Verb:    Verb(r.Intn(3)),
			Written: fmt.Sprintf("%d.%d", c.ID, turn),
		}
		switch {
		case c.door.sight == Own && r.Intn(2) == 0:
			touch.Key += "@" + c.door.addr
		case c.door.sight != All && touch.Verb == Read:
			touch.Verb = Swap
		}
		c.touch(h, touch)
		time.Sleep(time.Duration(r.Intn(8)) * time.Millisecond)
	})
}

func (c *Client) touch(h *History[Touch], touch Touch) Outcome {
	conn := c.connected()
	if conn == nil {
		return Failed
	}
	event := Event[Touch]{Client: c.ID, Call: now()}
	answer, err := conn.Do(touch.command()...)
	event.Return = now()
	if err != nil {
		c.drop(err)
		event.Outcome = Unknown
	} else if touch.Verb != Write && answer != nil {
		touch.Seen = answer.(string)
	}
	event.Steps = []Touch{touch}
	h.Record(event)
	return event.Outcome
}

// LastReads reads every key of the history once more, and writes to it, so
// that any door shows the newest.
func LastReads(c *Client, h *History[Touch]) {
	seen := map[string]bool{}
	for i, e := range h.Events() {
		if key := e.Steps[0].Key; !seen[key] {
			seen[key] = true
			tries := 0
			insist(func() Outcome {
				tries++
				return c.touch(h, Touch{Key: key, Verb: Swap, Written: fmt.Sprintf("last.%d.%d", i, tries)})
			})
		}
	}
}

type touched struct {
	Touch
	known bool
}

var register = porcupine.Model{
	Partition: func(history []porcupine.Operation) [][]porcupine.Operation {
		keys := map[string][]porcupine.Operation{}
		for _, op := range history {
			key := op.Input.(touched).Key
			keys[key] = append(keys[key], op)
		}
		parts := make([][]porcupine.Operation, 0, len(keys))
		for _, part := range keys {
			parts = append(parts, part)
		}
		return parts
	},
	Init: func() any { return "" },
	Step: func(state, input, _ any) (bool, any) {
		op := input.(touched)
		if op.known && op.Verb != Write && op.Seen != state {
			return false, state
		}
		if op.Verb == Read {
			return true, state
		}
		return true, op.Written
	},
	DescribeOperation: func(input, _ any) string { return fmt.Sprintf("%+v", input) },
}

// Linearizable checks the history with Porcupine, and names the keys whose
// operations fit no order.
func Linearizable(events []Event[Touch], limit time.Duration) (bad []string, undecided []string) {
	var ops []porcupine.Operation
	for _, e := range events {
		touch, known := e.Steps[0], e.Outcome == Done
		if e.Outcome == Failed || !known && touch.Verb == Read {
			continue
		}
		end := e.Return
		if !known {
			// It may take effect at any time from now on.
			end = int64(1) << 62
		}
		ops = append(ops, porcupine.Operation{ClientId: e.Client, Input: touched{touch, known}, Call: e.Call, Return: end})
	}
	alone := register
	alone.Partition = nil
	for _, part := range register.Partition(ops) {
		key := part[0].Input.(touched).Key
		switch porcupine.CheckOperationsTimeout(alone, part, limit) {
		case porcupine.Illegal:
			bad = append(bad, key)
		case porcupine.Unknown:
			undecided = append(undecided, key)
		case porcupine.Ok:
		}
	}
	return bad, undecided
}
