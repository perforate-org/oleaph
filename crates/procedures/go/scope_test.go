package oleaph

import (
	"encoding/hex"
	"encoding/json"
	"os"
	"strings"
	"testing"
	"time"

	"github.com/perforate-org/oleaph-go/oleaphtest"
)

// = docs/app-data.md#what-an-app-keeps
// # all lay it out in the same bytes
func TestAScopeLiesAsInEveryLanguage(t *testing.T) {
	game := scopeNamed("game")
	one := NewType("one", func(s Scope) Map[uint8, uint8] { return s.Map[uint8, uint8]("m") })
	for want, got := range map[string][]byte{
		"\xfe\x01game\x00\x01": game.path,
		"\xfe\x01game\x00\x01\x02r\x00\xff\x00\x01\x037\x00\x01\x03-1\x00\x01\x04\x00\xff\x09\x00\x01": scopeOf(scopeOf(scopeOf(scopeOf(game, "r\x00"), 7), int8(-1)), []byte{0, 9}).path,
		"\xfe\x01game\x00\x01\x01m\x00\x01\x10\x05":                                                    game.Map[uint8, uint8]("m").at(5),
		"\xfe\x01game\x00\x01\x05one\x00\x01\x01m\x00\x01\x10":                                         one.Named("game").One().prefix,
		"\xfe\x01game\x00\x01\x02a\x00\x01\x05one\x00\x01\x01m\x00\x01\x10":                            one.Named("game").Of("a").prefix,
		"\xff\x07\x00\x01\xfe\x01game\x00\x01\x05one\x00\x01\x01m\x00\x01\x10":                         one.Named("game").InPlot(uint8(7)).prefix,
		"\xfe\x01game\x00\x01\x01s\x00\x01\x11":                                                        game.Set[uint8]("s").items.prefix,
		"\xfe\x01game\x00\x01\x02a\x00\x01\x037\x00\x01\x11":                                           NewSet[string]("game").Of("a").Of(uint64(7)).items.prefix,
		"\xffp\x00\xff\x01\x00\x01\xfe\x01game\x00\x01\x11":                                            NewSet[string]("game").InPlot("p").items.prefix,
		"\xfe\x01game\x00\x01\x01c\x00\x01":                                                            game.Cell[uint8]("c").scope.path,
		"\xfe\x01game\x00\x01\x01n\x00\x01":                                                            game.Counter("n").scope.path,
		"\xfe\x01game\x00\x01\x01l\x00\x01\x16":                                                        game.Limit("l", 1, time.Second).key(),
	} {
		if string(got) != want {
			t.Errorf("%q, not %q", got, want)
		}
	}
}

// = docs/app-data.md#what-an-app-keeps
// # all lay it out in the same bytes
func TestMapsAreLaidOutAsInEveryLanguage(t *testing.T) {
	var all struct {
		Maps []struct {
			Map struct {
				Named *string
				Plot  *struct{ Kind, Value string }
			}
			Key struct{ Kind, Value string }
			Hex string
		}
	}
	readJSON(t, "../../access/data/tests/layout.json", &all)
	tried := 0
	for _, example := range all.Maps {
		if example.Map.Named == nil {
			continue
		}
		tried++
		at := []byte{}
		switch name := *example.Map.Named; example.Key.Kind {
		case "u32":
			at = NewMap[uint32, string](name).at(1)
		case "text":
			at = NewMap[string, string](name).at(example.Key.Value)
		case "u64":
			if m := NewMap[uint64, string](name); example.Map.Plot != nil {
				at = m.InPlot(example.Map.Plot.Value).at(9)
			} else {
				at = m.at(3)
			}
		}
		if hex.EncodeToString(at) != example.Hex {
			t.Errorf("%+v is %x", example, at)
		}
	}
	if tried != 4 {
		t.Errorf("tried %d", tried)
	}
}

func readJSON(t *testing.T, path string, into any) {
	t.Helper()
	file, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(file, into); err != nil {
		t.Fatal(err)
	}
}

type place struct {
	Score int64
	Name  string
}

type ranking struct {
	scores Map[string, int64]
	order  Set[place]
}

func (r ranking) set(name string, score int64) {
	if old, ok := r.scores.Get(name); ok {
		r.order.Delete(place{old, name})
	}
	r.scores.Put(name, score)
	r.order.Add(place{score, name})
}

func (r ranking) top() string {
	var names []string
	for at := range r.order.Backward() {
		names = append(names, at.Name)
	}
	return strings.Join(names, " ")
}

var rankings = NewType("ranking", func(s Scope) ranking {
	return ranking{s.Map[string, int64]("scores"), s.Set[place]("order")}
})

func TestATypeOfOnesOwnHasOneForEachKey(t *testing.T) {
	oleaphtest.Empty(t)
	game := rankings.Named("game")
	red := game.Of("red")
	red.set("ann", 1)
	red.set("bob", 2)
	red.set("cat", -3)
	red.set("ann", 5)
	if top := red.top(); top != "ann bob cat" {
		t.Error(top)
	}
	game.Of("blue").set("dan", 1)
	if top := game.Of("blue").top() + game.One().top() + game.InPlot("red").top(); top != "dan" {
		t.Error(top)
	}
	if refusalOf(func() { NewType("bad", func(s Scope) any { return s.Set[float64]("m") }) }) == nil {
		t.Error("what cannot be kept is taken")
	}
}
