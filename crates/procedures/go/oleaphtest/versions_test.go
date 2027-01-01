package oleaphtest_test

import (
	"bytes"
	"slices"
	"strings"
	"testing"

	"github.com/perforate-org/oleaph-go"
	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/oleaphtest"
)

type (
	place struct {
		Score uint64
		Name  string
	}
	ranking struct {
		scores oleaph.Map[string, uint64]
		order  oleaph.Set[place]
		log    oleaph.Journal[string]
		days   oleaph.Named[oleaph.Cell[uint64]]
	}
	more = []oleaph.Migration
)

func times(of oleaph.Data, by uint64) oleaph.Migration {
	return oleaph.Change(of, func(n uint64) uint64 { return n * by }, func(n uint64) uint64 { return n / by })
}

func days(s oleaph.Scope) oleaph.Cell[uint64] { return s.Cell[uint64]("days") }

func newRanking(s oleaph.Scope) ranking {
	return ranking{
		s.Map[string, uint64]("scores"), s.Set[place]("order"), s.Journal[string]("log"), streaks.At(s.Scope("streak")),
	}
}

var (
	streaks  = oleaph.NewType("streak", days, oleaph.Versions{2: func(s oleaph.Scope) more { return more{times(days(s), 7)} }})
	rankings = oleaph.NewType("ranking", newRanking, oleaph.Versions{
		2: func(s oleaph.Scope) more { return more{times(newRanking(s).scores, 10)} },
		3: func(s oleaph.Scope) more {
			r := newRanking(s)
			return more{
				times(r.scores, 100),
				oleaph.Each(r.scores, func(name string, score uint64, _ oleaph.Place) { r.order.Add(place{score, name}) }),
				oleaph.Upgrade(r.days, 2),
			}
		},
		4: func(s oleaph.Scope) more {
			longer, shorter := func(name string) string { return name + "!" }, func(name string) string { return name[:len(name)-1] }
			return more{oleaph.Change(newRanking(s).log, longer, shorter)}
		},
	})
	game, other = rankings.Named("game"), rankings.Named("other")
)

func TestEachPartOfAStructureIsWrittenAgainAsItsVersionsSay(t *testing.T) {
	oleaphtest.Empty(t)
	rooms := []ranking{game.Of("hall"), game.Of("bar"), game.InPlot(7), other.One()}
	set := func(rooms []ranking, before int) {
		oleaphtest.Before(before, func() {
			for i, room := range rooms {
				room.scores.Put("ann", uint64(i+1)*1000)
				room.log.Append("ann!")
				room.days.Of("ann").Set(14)
			}
		})
	}
	same := func() {
		t.Helper()
		for i, room := range rooms {
			score, _ := room.scores.Get("ann")
			said, _ := room.log.Get(0)
			if days, _ := room.days.Of("ann").Get(); score != uint64(i+1)*1000 || said != "ann!" || days != 14 {
				t.Errorf("room %d has %d, %s and %d", i, score, said, days)
			}
		}
	}
	set(rooms, 11)
	held := map[string]bool{}
	for _, kept := range host.Here.Dump() {
		held[string(kept.Value)] = true
	}
	if !held["1"] || !held["4"] || !held["2"] {
		t.Errorf("not as before the first version: %v", held)
	}
	same()
	set(rooms, 12)
	same()
	oleaphtest.Migrate(t)
	same()
	// What visits the value of a room wrote to the same room.
	for i, room := range rooms {
		got, want := slices.Collect(room.order.All()), []place{{uint64(i+1) * 1000, "ann"}}
		if !slices.Equal(got, want) {
			t.Errorf("room %d has %v", i, got)
		}
	}
	formats := formatsOf()
	for format, want := range map[byte]int{1: 4, 12: 9 + 3, 13: 3 + 1} {
		if got := bytes.Count(formats, []byte{format}); got != want {
			t.Errorf("%d values in the format %d, not %d: %v", got, format, want, formats)
		}
	}
	var told string
	for _, card := range calls.Cards() {
		if card.Name == "oleaph:migrations" {
			told = card.Description
		}
	}
	for line, want := range map[string]int{" 1 11 12\n": 1, " 1 12\n": 2, " 1 13\n": 3} {
		if got := strings.Count(told, line); got != want {
			t.Errorf("%d are%s, not %d: %s", got, line, want, told)
		}
	}
}

func TestWhatIsSaidWrongOfVersionsIsRefused(t *testing.T) {
	refused(t, "has no version 2", func() {
		oleaph.NewType("bad", days, oleaph.Versions{3: func(oleaph.Scope) more { return nil }})
	})
	refused(t, `ranking "third" is of version 4 of its type: add Upgrade(…, 4)`, func() { rankings.Named("third").Of("x") })
	refused(t, "the streak within another type is of version 2", func() {
		oleaph.NewType("outer", func(s oleaph.Scope) oleaph.Cell[uint64] { return streaks.In(s.Scope("s")) }).Named("x").One()
	})
}
