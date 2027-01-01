package oleaph

import (
	"errors"
	"fmt"
	"slices"
	"strings"
	"testing"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
	"github.com/perforate-org/oleaph-go/oleaphtest"
)

type (
	personV1 struct{ First, Last string }
	person   struct{ Name string }
	room     struct {
		people Map[string, person]
		names  Map[string, string]
	}
)

var (
	rooms = NewType("room", func(s Scope) room {
		return room{s.Map[string, person]("people"), s.Map[string, string]("names")}
	}).Named("migrated.rooms")
	people  = rooms.One().people
	names   = rooms.One().names
	version = NewCell[int]("migrated.version")
	blobs   = NewMap[string, []byte]("migrated.blobs")
	done    = NewSet[string]("migrated.done")
)

func init() {
	Migrate(Migrations{
		2: Change(people,
			func(p personV1) person { return person{p.First + " " + p.Last} },
			func(p person) personV1 {
				first, last, _ := strings.Cut(p.Name, " ")
				return personV1{first, last}
			}),
		3: Each(people, func(id string, p person, at Place) {
			in := rooms.One()
			if plot, ok := at.Plot[string](); ok {
				in = rooms.InPlot(plot)
			}
			if of := at.Of(); len(of) > 0 {
				in = rooms.Of(of[0].(string))
			}
			in.names.Put(p.Name, id)
		}),
		4: Once(func() { done.Add("once") }),
		5: Settled(blobs),
		6: Change(version, func(was string) int { return len(was) }, nil),
		7: Settled(),
	})
}

func TestTheDatabaseIsToldOfTheMigrations(t *testing.T) {
	for _, card := range calls.Cards() {
		if card.Name == "oleaph:migrations" {
			want := fmt.Sprintf("map %x 5\nmap %x 1 2 3\nmap %x 1 6!\nonce 4\nsettled 7\n",
				blobs.data().Prefix, people.data().Prefix, version.data().Prefix)
			if got := card.Description; got != want {
				t.Errorf("%s, not %s", got, want)
			}
			return
		}
	}
	t.Error("no card says them")
}

func TestOldValuesAreReadAsNewOnes(t *testing.T) {
	oleaphtest.Empty(t)
	oleaphtest.Before(2, func() { people.Put("a", person{"Ann Lee"}) })
	if held := host.Here.Dump()[0].Value; string(held) != `{"First":"Ann","Last":"Lee"}` {
		t.Errorf("%s was written before the change", held)
	}
	if p, ok := people.Get("a"); !ok || p.Name != "Ann Lee" {
		t.Error(p)
	}
	for id, p := range people.All() {
		if id != "a" || p.Name != "Ann Lee" {
			t.Error(id, p)
		}
	}
	people.Put("a", person{"Ann Lee"})
	if held := host.Here.Dump()[0].Value; string(held) != "\xc1\x03"+`{"Name":"Ann Lee"}` {
		t.Errorf("%q is written after", held)
	}
}

func TestMigrationsAreMadeInEveryPlotAndPart(t *testing.T) {
	oleaphtest.Empty(t)
	oleaphtest.Before(2, func() {
		rooms.InPlot("x").people.Put("a", person{"Ann Lee"})
		rooms.Of("r").people.Put("a", person{"Cat Fox"})
		people.Put("b", person{"Bob Day"})
	})
	oleaphtest.Migrate(t)
	for id, in := range map[string]room{"Ann Lee": rooms.InPlot("x"), "Bob Day": rooms.One(), "Cat Fox": rooms.Of("r")} {
		if _, ok := in.names.Get(id); !ok {
			t.Errorf("%s is not visited where it is", id)
		}
	}
	if !done.Has("once") {
		t.Error("what runs once did not")
	}
	names.Clear()
	oleaphtest.Migrate(t)
	if _, again := names.Get("Bob Day"); again {
		t.Error("a value is visited twice")
	}
}

func TestAChangeWithNoWayBackWritesNoOldValue(t *testing.T) {
	oleaphtest.Empty(t)
	host.DB.Put(version.scope.keys(layout.ACell), []byte("abc"), host.Lasts)
	if v, _ := version.Get(); v != 3 {
		t.Error(v)
	}
	defer func() {
		if refused, ok := recover().(*Refused); !ok || !strings.Contains(refused.Error(), "migration 6 has no way back") {
			t.Error(refused)
		}
	}()
	oleaphtest.Before(6, func() { version.Set(1) })
}

func TestAFormatThatTheAppDoesNotKnowIsRefused(t *testing.T) {
	oleaphtest.Empty(t)
	for _, held := range []struct {
		put  func([]byte)
		read func()
	}{
		// From a version of the app to come, and from before what is settled.
		{func(v []byte) {
			names.Put("a", "")
			host.DB.Put(host.Here.Dump()[0].Key, append([]byte("\xc1\x09"), v...), host.Lasts)
		}, func() { names.Get("a") }},
		{func(v []byte) { blobs.Put("a", nil); host.DB.Put(host.Here.Dump()[0].Key, v, host.Lasts) }, func() { blobs.Get("a") }},
	} {
		held.put([]byte("x"))
		func() {
			defer func() {
				if _, ok := recover().(*Refused); !ok {
					t.Error("it is read")
				}
			}()
			held.read()
		}()
		calls.Empty()
	}
}

func TestBytesThatLookMarkedAreKept(t *testing.T) {
	oleaphtest.Empty(t)
	plain := NewMap[string, []byte]("plain")
	for _, value := range [][]byte{{}, {0xc1}, {0xc1, 2, 3}, []byte("a")} {
		plain.Put("a", value)
		if got, _ := plain.Get("a"); !slices.Equal(got, value) {
			t.Errorf("%x came back as %x", value, got)
		}
	}
}

func TestTheAppIsSetUpByWhatTheInstallerSays(t *testing.T) {
	oleaphtest.Empty(t)
	type config struct {
		Title string `json:"title"`
	}
	title := NewCell[string]("title")
	Setup(func(c config) error {
		if c.Title == "bad" {
			return errors.New("not that title")
		}
		title.Set("<" + c.Title + ">")
		return nil
	})
	for said, want := range map[string]string{
		"": "<>", `{"title":"Tea"}`: "<Tea>", `{"title":"bad"}`: "not that title", `{"tittle":"x"}`: "takes no such settings",
	} {
		_, err := oleaphtest.Call("oleaph:setup", []byte(said))
		got, _ := title.Get()
		if err != nil {
			got = err.Error()
		}
		if !strings.Contains(got, want) {
			t.Errorf("%q gives %s, not %s", said, got, want)
		}
	}
}
