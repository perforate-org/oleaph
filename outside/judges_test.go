package main

import (
	"maps"
	"slices"
	"testing"
	"time"
)

// Each history here is one a sound database gives, then the same history
// with one answer spoilt as a fault of the database would spoil it. A judge
// that calls the first broken, or the second sound, is of no use.

func touch(call, end int64, verb Verb, written, seen string) Event[Touch] {
	return Event[Touch]{Call: call, Return: end, Steps: []Touch{{"k", verb, written, seen}}}
}

func unknown[S any](e Event[S]) Event[S] {
	e.Outcome = Unknown
	return e
}

func TestSingleKeys(t *testing.T) {
	for _, c := range []struct {
		name   string
		events []Event[Touch]
		sound  bool
	}{
		{"one after another", []Event[Touch]{
			touch(1, 2, Write, "a", ""), touch(3, 4, Swap, "b", "a"), touch(5, 6, Read, "", "b"),
		}, true},
		{"a read of what was replaced", []Event[Touch]{
			touch(1, 2, Write, "a", ""), touch(3, 4, Write, "b", ""), touch(5, 6, Read, "", "a"),
		}, false},
		{"at once with the write", []Event[Touch]{
			touch(1, 2, Write, "a", ""), touch(3, 6, Write, "b", ""), touch(4, 5, Read, "", "a"),
		}, true},
		{"back in time", []Event[Touch]{
			touch(1, 2, Write, "a", ""), touch(3, 9, Write, "b", ""), touch(4, 5, Read, "", "b"), touch(6, 7, Read, "", "a"),
		}, false},
		{"an acknowledged write lost", []Event[Touch]{
			touch(1, 2, Write, "a", ""), touch(3, 4, Read, "", ""),
		}, false},
		{"an unanswered write, seen late", []Event[Touch]{
			unknown(touch(1, 2, Write, "a", "")), touch(3, 4, Read, "", ""), touch(5, 6, Read, "", "a"),
		}, true},
		{"an unanswered write, seen and gone", []Event[Touch]{
			unknown(touch(1, 2, Write, "a", "")), touch(3, 4, Read, "", "a"), touch(5, 6, Read, "", ""),
		}, false},
		{"two swaps of the same value", []Event[Touch]{
			touch(1, 2, Write, "a", ""), touch(3, 6, Swap, "b", "a"), touch(4, 5, Swap, "c", "a"),
		}, false},
	} {
		bad, undecided := Linearizable(c.events, time.Minute)
		if len(undecided) > 0 || (len(bad) == 0) != c.sound {
			t.Errorf("%s: bad %v, undecided %v", c.name, bad, undecided)
		}
	}
}

func read(key string, seen ...int) Act { return Act{Key: key, Seen: append([]int{}, seen...)} }

func change(key string, number int) Act { return Act{Key: key, Change: true, Number: number} }

func did(call, end int64, acts ...Act) Event[Act] {
	return Event[Act]{Call: call, Return: end, Steps: acts}
}

func failed(e Event[Act]) Event[Act] {
	e.Outcome = Failed
	return e
}

type transactions struct {
	name   string
	kind   Kind
	events []Event[Act]
	// The anomaly that must be among those found; none for a sound one.
	anomaly string
}

func TestTransactions(t *testing.T) {
	for _, c := range []transactions{
		{"lists, one after another", Lists, []Event[Act]{
			did(1, 2, change("x", 1), change("y", 2)), did(3, 4, read("x", 1), change("x", 3), read("x", 1, 3)), did(5, 6, read("x", 1, 3), read("y", 2)),
		}, ""},
		{"a stale read, which a serial order allows", Lists, []Event[Act]{
			did(1, 2, change("x", 1)), did(3, 4, read("x")), did(5, 6, read("x", 1)),
		}, ""},
		{"a transaction refused, and seen", Lists, []Event[Act]{
			failed(did(1, 2, change("x", 1))), did(3, 4, read("x", 1)),
		}, "G1a"},
		{"half a transaction seen", Lists, []Event[Act]{
			did(1, 2, change("x", 1), change("x", 2)), did(3, 4, read("x", 1)), did(5, 6, read("x", 1, 2)),
		}, "G1b"},
		{"one key of two seen", Lists, []Event[Act]{
			did(1, 2, change("x", 1), change("y", 2)), did(3, 4, read("x", 1), read("y")), did(5, 6, read("x", 1), read("y", 2)),
		}, "G-single"},
		{"each did not see the other", Lists, []Event[Act]{
			did(1, 4, read("x"), change("y", 1)), did(2, 3, read("y"), change("x", 2)), did(5, 6, read("x", 2), read("y", 1)),
		}, "G2-item"},
		{"each saw the other", Lists, []Event[Act]{
			did(1, 4, read("x", 2), change("y", 1)), did(2, 3, read("y", 1), change("x", 2)),
		}, "G1c"},
		{"a key read twice, changed between", Lists, []Event[Act]{
			did(1, 2, change("x", 1)), did(3, 4, read("x"), read("x", 1)),
		}, "internal"},
		{"two orders of one list", Lists, []Event[Act]{
			did(1, 2, change("x", 1)), did(1, 2, change("x", 2)), did(3, 4, read("x", 1, 2)), did(5, 6, read("x", 2, 1)),
		}, "incompatible-order"},
		{"an append made twice", Lists, []Event[Act]{
			did(1, 2, change("x", 1)), did(3, 4, read("x", 1, 1)),
		}, "duplicate-elements"},
		{"values, one after another", Values, []Event[Act]{
			did(1, 2, change("x", 1), change("y", 2)), did(3, 4, read("x", 1), change("x", 3)), did(5, 6, read("x", 3), read("y", 2)),
		}, ""},
		{"a refused value seen", Values, []Event[Act]{
			failed(did(1, 2, change("x", 1))), did(3, 4, read("x", 1)),
		}, "G1a"},
		{"values, each did not see the other", Values, []Event[Act]{
			did(1, 4, read("x"), read("y"), change("y", 1)), did(2, 3, read("x"), read("y"), change("x", 2)),
		}, "G2-item"},
		{"values, one key of two seen", Values, []Event[Act]{
			did(1, 2, read("x"), change("x", 1), read("y"), change("y", 2)), did(3, 4, read("x", 1), read("y")),
		}, "G-single"},
		{"values, a write lost", Values, []Event[Act]{
			did(1, 2, change("x", 1)), did(3, 6, read("x", 1), change("x", 2)), did(4, 5, read("x", 1), change("x", 3)),
		}, "G2-item"},
	} {
		c.check(t)
	}
}

func (c transactions) check(t *testing.T) {
	found := Serializable(c.kind, c.events, Any)
	names := slices.Sorted(maps.Keys(found))
	if c.anomaly == "" && len(found) > 0 || c.anomaly != "" && !slices.Contains(names, c.anomaly) {
		t.Errorf("%s: found %v, not %q", c.name, names, c.anomaly)
	}
	if slices.Contains(slices.Concat(slices.Collect(maps.Values(found))...), "") {
		t.Errorf("%s: an anomaly without words", c.name)
	}
}

func TestLostAppends(t *testing.T) {
	events := []Event[Act]{
		did(1, 2, change("x", 1)),
		unknown(did(1, 2, change("x", 2))),
		failed(did(1, 2, change("x", 3))),
		did(3, 9, change("x", 4)),
		did(5, 6, change("x", 5), read("x", 1, 5)),
		// It alone may be shown an old state.
		did(7, 8, read("x")),
	}
	if lost := Lost(events); len(lost) != 0 {
		t.Errorf("none is lost: %v", lost)
	}
	events[4] = did(5, 6, change("x", 5), read("x", 5))
	if lost := Lost(events); !slices.Equal(lost, []string{"x: 1"}) {
		t.Errorf("1 is lost: %v", lost)
	}
}

func TestWhatTheClientPrints(t *testing.T) {
	acts := func() []Act { return []Act{read("a"), change("a", 7), read("b")} }
	for out, want := range map[string]Outcome{
		"a = 5\nb = (none)\ncommitted at v9\n":    Done,
		"a = 5\nb = (none)\naborted: try again\n": Failed,
		"a = 5\nb = (none)\nunknown: no answer\n": Unknown,
		"b = 5\na = 5\ncommitted at v9\n":         Unknown,
		"committed at v9\n":                       Unknown,
		"":                                        Unknown,
	} {
		got := acts()
		if is := outcome(out, got); is != want {
			t.Errorf("%q: %v, not %v", out, is, want)
		}
		if want == Done && (!slices.Equal(got[0].Seen, []int{5}) || len(got[2].Seen) != 0) {
			t.Errorf("%q: read as %v", out, got)
		}
	}
}
