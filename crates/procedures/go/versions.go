package oleaph

import (
	"fmt"
	"reflect"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/formats"
	"github.com/perforate-org/oleaph-go/internal/layout"
)

// Versions is what brings the data that a type of your own keeps in a scope to each of its versions from the
// one before, by numbers of the type's own from 2 on: what every version has forever, as the migrations of
// an app.
//
//	var rankings = oleaph.NewType("ranking", newRanking, oleaph.Versions{
//		2: func(s oleaph.Scope) []oleaph.Migration {
//			return []oleaph.Migration{oleaph.Change(s.Map[string, int64]("scores"), up, down)}
//		},
//	})
//
// An app that keeps data of the type says with [Upgrade] which of its migrations brings it there.
type Versions map[int]func(Scope) []Migration

// versioned is data of a type that has versions.
type versioned struct {
	// label is what an app's developer knows it as.
	label string
	// scope is its own, in which its parts lie.
	scope Scope
	// steps is what brings it to each version, that to the version 2 first.
	steps []func(Scope) []Migration
}

// newest is the version that the type is of.
func (v versioned) newest() int { return len(v.steps) + 1 }

// name is what its keys begin with, in no plot and split by nothing.
func (v versioned) name() string {
	at, err := layout.Locate(v.scope.keys(layout.AMap))
	if err != nil {
		panic("oleaph: " + err.Error())
	}
	return string(at.Key[:len(at.Key)-1])
}

var (
	// reached is the version that the app brings each to, by its name.
	reached = map[string]int{}
	// waiting is those made before the app said all of that, until it did.
	waiting = []versioned{}
	// moment is what is going on as data of types is made.
	moment = starting
)

const (
	// starting is before the app said what its migrations are.
	starting = iota
	// trying is while a type is made that is of no data.
	trying
	// said is after that.
	said
)

func init() { calls.BeforeAll(checkVersions) }

// note notes that data is made, and panics if the app said that it is not brought to its version.
func (v versioned) note() {
	switch {
	case len(v.steps) == 0 || moment == trying:
	case moment == starting:
		waiting = append(waiting, v)
	default:
		v.check()
	}
}

func (v versioned) check() {
	if to := v.newest(); max(reached[v.name()], 1) < to {
		panic(fmt.Sprintf("oleaph: %s is of version %d of its type: add Upgrade(…, %d) to what Migrate is given", v.label, to, to))
	}
}

// checkVersions panics unless all data is brought to the version that its type is of, from now on too.
func checkVersions() {
	moment = said
	for _, v := range waiting {
		v.check()
	}
	waiting = nil
}

// stepsOf is the steps that the versions of the type kind say.
func stepsOf(kind string, versions []Versions) (steps []func(Scope) []Migration) {
	for _, each := range versions {
		for range each {
			step := each[len(steps)+2]
			if step == nil {
				panic(fmt.Sprintf("oleaph: the type %s has no version %d: they are numbered from 2 on, and each stays", kind, len(steps)+2))
			}
			steps = append(steps, step)
		}
	}
	return steps
}

// Upgrade brings data of a type of your own to a version of that, with what its [Versions] say of each one
// since that which it was brought to before.
//
// As every migration, it is of the data in every plot, and for every key that Of was given. For data of a
// type within another, that other says it in its own Versions, of [Type.At].
func Upgrade[T any](of Named[T], version int) Migration {
	return Migration{upgrade: &upgrade{of.versioned(), version}}
}

// upgrade is an [Upgrade].
type upgrade struct {
	of versioned
	to int
}

// all is the migrations that it is.
func (u upgrade) all() (all []formats.Migration) {
	name := u.of.name()
	before := max(reached[name], 1)
	if u.to <= before || u.to > u.of.newest() {
		panic(fmt.Sprintf("oleaph: %s goes from version %d up to %d, and not to %d", u.of.label, before, u.of.newest(), u.to))
	}
	reached[name] = u.to
	for _, step := range u.of.steps[before-1 : u.to-1] {
		for i, m := range step(u.of.scope) {
			switch {
			case m.is.Run != nil:
				panic("oleaph: what runs Once is for the app to say: a type may have much data, or none")
			case m.is.Visit != nil:
				// What visits a value of one room is to write to what that room has.
				m.is.Visit = func(key []byte, at layout.Located, v reflect.Value) {
					there := Scope{layout.PathIn(key, []byte(name))}
					step(there)[i].is.Visit(key, at, v)
				}
			}
			all = append(all, m.all()...)
		}
	}
	return all
}

// all is the migrations that it is: more than one for an [Upgrade].
func (m Migration) all() []formats.Migration {
	if m.upgrade != nil {
		return m.upgrade.all()
	}
	return []formats.Migration{m.is}
}
