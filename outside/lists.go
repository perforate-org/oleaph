package main

import (
	"fmt"
	"math/rand"
	"strconv"
	"strings"
	"time"
)

// Act is a step of a transaction. A list key holds the numbers appended to
// it; a register key holds the last one written, or none.
type Act struct {
	Key    string
	Change bool
	Number int
	Seen   []int
}

// Appends drives transactions on lists within one shard: `MULTI` with
// `APPEND` and `GET`, half of them after a `WATCH` and reads outside it.
func Appends(clients []*Client, h *History[Act], stop <-chan struct{}) {
	each(clients, stop, func(c *Client, r *rand.Rand, turn int) {
		group := fmt.Sprintf("{l%d-%d}", turn/60, r.Intn(2))
		acts := make([]Act, 1+r.Intn(4))
		for i := range acts {
			acts[i] = Act{Key: group + strconv.Itoa(r.Intn(3)), Change: r.Intn(2) == 0, Number: c.number(turn, i)}
		}
		watch := r.Intn(2) == 0
		c.appends(h, acts, watch)
		time.Sleep(time.Duration(r.Intn(20)) * time.Millisecond)
	})
}

func numbers(answer any) ([]int, error) {
	seen := []int{}
	if answer == nil {
		return seen, nil
	}
	text, ok := answer.(string)
	if !ok {
		return nil, fmt.Errorf("not a list: %v", answer)
	}
	for part := range strings.SplitSeq(strings.TrimSuffix(text, ","), ",") {
		number, err := strconv.Atoi(part)
		if err != nil {
			return nil, err
		}
		seen = append(seen, number)
	}
	return seen, nil
}

func (c *Client) appends(h *History[Act], acts []Act, watch bool) Outcome {
	conn := c.connected()
	if conn == nil {
		return Failed
	}
	event := Event[Act]{Client: c.ID, Call: now()}
	err := conn.appends(&event, acts, watch)
	event.Return = now()
	if err != nil {
		c.drop(err)
		event.Outcome = Unknown
	}
	h.Record(event)
	return event.Outcome
}

// appends runs the acts as one transaction. Under a watch the reads that
// come before any change are made ahead of `MULTI`, as programs do.
func (c *Conn) appends(event *Event[Act], acts []Act, watch bool) error {
	event.Steps = acts
	if watch {
		ahead, err := c.ahead(acts)
		if err != nil {
			return err
		}
		acts = acts[ahead:]
	}
	if err := c.queue(acts); err != nil {
		return err
	}
	answer, err := c.Do("EXEC")
	if err != nil {
		return err
	}
	answers, ran := answer.([]any)
	if !ran {
		event.Outcome = Failed
		return nil
	}
	return heard(acts, answers)
}

// ahead watches and reads the keys of the reads that come before any
// change, and returns how many those are.
func (c *Conn) ahead(acts []Act) (int, error) {
	for i := range acts {
		act := &acts[i]
		if act.Change {
			return i, nil
		}
		if _, err := c.Do("WATCH", act.Key); err != nil {
			return i, err
		}
		answer, err := c.Do("GET", act.Key)
		if err != nil {
			return i, err
		}
		if act.Seen, err = numbers(answer); err != nil {
			return i, err
		}
	}
	return len(acts), nil
}

func (c *Conn) queue(acts []Act) error {
	if _, err := c.Do("MULTI"); err != nil {
		return err
	}
	for _, act := range acts {
		command := []string{"GET", act.Key}
		if act.Change {
			command = []string{"APPEND", act.Key, strconv.Itoa(act.Number) + ","}
		}
		if _, err := c.Do(command...); err != nil {
			return err
		}
	}
	return nil
}

// heard notes what `EXEC` answered for each act.
func heard(acts []Act, answers []any) error {
	if len(answers) != len(acts) {
		return fmt.Errorf("%d answers to %d commands", len(answers), len(acts))
	}
	for i := range acts {
		if acts[i].Change {
			continue
		}
		var err error
		if acts[i].Seen, err = numbers(answers[i]); err != nil {
			return err
		}
	}
	return nil
}

// LastLists reads every list of the history once more, and appends to it, so
// that any door shows the newest.
func LastLists(c *Client, h *History[Act]) {
	seen, tries := map[string]bool{}, 0
	for _, e := range h.Events() {
		for _, act := range e.Steps {
			if !seen[act.Key] {
				seen[act.Key] = true
				insist(func() Outcome {
					tries++
					last := Act{Key: act.Key, Change: true, Number: c.number(tries, 9)}
					return c.appends(h, []Act{last, {Key: act.Key}}, false)
				})
			}
		}
	}
}
