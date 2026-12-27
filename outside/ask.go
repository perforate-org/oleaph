package main

import (
	"flag"
	"fmt"
	"os"
	"slices"
	"strings"
	"time"
)

// Purpose is what a run is for.
type Purpose int

const (
	// Test breaks a cluster within its promises, and judges them.
	Test Purpose = iota
	// Prove breaks one past its promises: each judge must find it.
	Prove
	// Forked has a committee with too many liars commit two histories: a
	// judge must find it. Which one does depends on where they part, and
	// on whether the members ever agree again to show the last of them.
	Forked
	// Again only judges the histories a run left.
	Again
)

type asked struct {
	Shape
	purpose Purpose
	faults  []Fault
	length  time.Duration
	seed    int64
}

func ask() (asked, error) {
	a := asked{Shape: Shape{Clients: 6}}
	flag.StringVar(&a.Binary, "binary", "../target/release/oleaph", "the `path` of the oleaph binary")
	flag.StringVar(&a.Dir, "dir", "", "an empty `directory` for the nodes and what they did (default a new one)")
	flag.DurationVar(&a.length, "for", time.Minute, "how long to break the cluster")
	flag.Int64Var(&a.seed, "seed", time.Now().UnixNano(), "what the random choices start from; timing differs from run to run")
	flag.TextVar(&a.Stands, "assurance", Crash, "which cluster: cft, three nodes that may fail, or bft, four of which one may lie")
	flag.TextVar(&a.Keep, "durability", Sync, "how the nodes of a cft cluster keep writes: sync, fast or interval")
	flag.IntVar(&a.Net, "net", 77, "the nodes are at 127.0.`n`.1 and on: another for each run at once")
	again := flag.Bool("again", false, "only judge the histories in the directory once more")
	prove := flag.Bool("prove", false, "break a cluster past its promises, and fail unless the judges find it (cft needs root)")
	named := flag.String("faults", "kill,pause,part", "which faults, of kill, pause, strand, part, power (needs root), split (cft), rewind and twin (bft)")
	flag.Parse()
	switch {
	case a.Stands == Byzantine && a.Keep != Sync:
		return a, fmt.Errorf("a bft cluster syncs every write: it has no durability %q", a.Keep)
	case *again:
		a.purpose = Again
	case *prove && a.Stands == Byzantine:
		a.purpose = Forked
	case *prove:
		a.purpose, a.Keep, a.Medium = Prove, Interval, Image
	default:
		if err := a.choose(*named); err != nil {
			return a, err
		}
	}
	return a, a.settle()
}

// choose takes the faults by their names.
func (a *asked) choose(named string) error {
	for name := range strings.SplitSeq(named, ",") {
		if name == "" {
			continue
		}
		i := slices.IndexFunc(Faults, func(f Fault) bool { return f.Name == name })
		if i < 0 {
			return fmt.Errorf("no fault is called %q", name)
		}
		if !slices.Contains(Faults[i].Stand, a.Stands) {
			return fmt.Errorf("a %s cluster does not promise to stand %q", a.Stands, name)
		}
		a.faults = append(a.faults, Faults[i])
		if name == "power" {
			a.Medium = Image
		}
	}
	return nil
}

func (a *asked) settle() (err error) {
	if a.Dir == "" {
		a.Dir, err = os.MkdirTemp("", "outside")
		return err
	}
	return os.MkdirAll(a.Dir, 0o755)
}
