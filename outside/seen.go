package main

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"
)

// Seen is what the clients of a run saw.
type Seen struct {
	registers History[Touch]
	lists     History[Act]
	values    History[Act]
}

func (s *Seen) files() map[string]any {
	return map[string]any{
		"single-keys.json": &s.registers.events, "one-shard.json": &s.lists.events, "across-shards.json": &s.values.events,
	}
}

// Load reads what a run saved in dir.
func Load(dir string) (*Seen, error) {
	s := &Seen{}
	for name, events := range s.files() {
		text, err := os.ReadFile(filepath.Join(dir, name))
		if err != nil {
			return nil, err
		}
		if err := json.Unmarshal(text, events); err != nil {
			return nil, err
		}
	}
	return s, nil
}

// Save writes it to dir.
func (s *Seen) Save(dir string) error {
	for name, events := range s.files() {
		text, err := json.Marshal(events)
		if err != nil {
			return err
		}
		if err := os.WriteFile(filepath.Join(dir, name), text, 0o644); err != nil {
			return err
		}
	}
	return nil
}

// working is clients at work.
type working struct {
	stop   func()
	lastly func()
}

// work sets every kind of client to work, until stop. Then lastly reads
// all they touched once more.
func (s *Seen) work(crowd Crowd) working {
	crossing, touching, listing := crowd.Clients(0, crowd.cluster.Clients), crowd.Clients(100, 6), crowd.Clients(200, 6)
	stop, all := make(chan struct{}), sync.WaitGroup{}
	for _, work := range []func(){
		func() { Registers(touching, &s.registers, stop) },
		func() { Appends(listing, &s.lists, stop) },
		func() { Across(crossing, &s.values, stop) },
	} {
		all.Add(1)
		go func() { defer all.Done(); work() }()
	}
	return working{
		stop: func() { close(stop); all.Wait() },
		lastly: func() {
			LastReads(touching[0], &s.registers)
			LastLists(listing[0], &s.lists)
			LastRegisters(crossing[0], &s.values)
		},
	}
}

func tally[S any](name string, events []Event[S]) (found []string) {
	count := map[Outcome]int{}
	for _, e := range events {
		count[e.Outcome]++
	}
	fmt.Printf("%s: %d done, %d refused, %d unknown\n", name, count[Done], count[Failed], count[Unknown])
	if count[Done] == 0 {
		found = append(found, "nothing got through: "+name)
	}
	return found
}

// judge names every promise that what they saw breaks.
func (s *Seen) judge() []string {
	return slices.Concat(
		tally("single keys", s.registers.Events()),
		tally("transactions on one shard", s.lists.Events()),
		tally("transactions across shards", s.values.Events()),
		judgeKeys(s.registers.Events()),
		judgeAppends(s.lists.Events()),
		judgeTransactions("transactions on one shard", Lists, s.lists.Events()),
		judgeTransactions("transactions across shards", Values, s.values.Events()),
	)
}

func judgeKeys(events []Event[Touch]) (found []string) {
	bad, undecided := Linearizable(events, 20*time.Second)
	if len(bad) > 0 {
		found = append(found, "not linearizable: "+strings.Join(bad, " "))
	}
	for _, key := range undecided {
		fmt.Println("no verdict in time on", key)
	}
	return found
}

func judgeAppends(events []Event[Act]) (found []string) {
	if lost := Lost(events); len(lost) > 0 {
		found = append(found, fmt.Sprintf("an append was lost, %d in all, first %s", len(lost), lost[0]))
	}
	return found
}

func judgeTransactions(name string, kind Kind, events []Event[Act]) (found []string) {
	for anomaly, all := range Serializable(kind, events, Any) {
		found = append(found, fmt.Sprintf("%s are not serializable: %s, %d times, first\n%s", name, anomaly, len(all), all[0]))
	}
	if len(found) == 0 {
		// Not promised, so told and not failed.
		for anomaly, all := range Serializable(kind, events, RealTime) {
			fmt.Printf("%s do not keep to real time: %s, %d times\n", name, anomaly, len(all))
		}
	}
	return found
}

// conclude says whether a run did what it was for.
func (p Purpose) conclude(found []string) error {
	signs := []string{"an append was lost", "transactions on one shard", "not linearizable"}
	switch p {
	case Prove:
		return proved(found, signs, len(signs))
	case Forked:
		return proved(found, signs, 1)
	default:
		if len(found) > 0 {
			return fmt.Errorf("%d promises broken:\n%s", len(found), strings.Join(found, "\n"))
		}
		fmt.Println("every promise kept")
		return nil
	}
}

// proved says whether so many of the signs are among what the judges found
// of what [Storm.Darken] or [Storm.Fork] broke.
func proved(found, signs []string, wanted int) error {
	fmt.Println(strings.Join(found, "\n"))
	unseen := slices.DeleteFunc(slices.Clone(signs), func(sign string) bool {
		return slices.ContainsFunc(found, func(s string) bool { return strings.HasPrefix(s, sign) })
	})
	if len(signs)-len(unseen) < wanted {
		return fmt.Errorf("the cluster was broken past its promises, and no judge says %q", unseen)
	}
	fmt.Println("the judges found what was broken")
	return nil
}
