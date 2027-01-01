package main

import (
	"errors"
	"fmt"
	"math/rand"
	"slices"
	"strings"
	"time"
)

// Fault breaks the cluster, and returns how to mend it.
type Fault struct {
	Name string
	// Stand are the clusters that promise to stand it.
	Stand []Assurance
	Break func(*Cluster, *rand.Rand) (what string, mend func() error)
}

// Faults are all that can be asked for, by name.
var Faults = []Fault{
	{"kill", []Assurance{Crash, Byzantine}, killSome},
	{"pause", []Assurance{Crash, Byzantine}, pauseSome},
	{"strand", []Assurance{Crash, Byzantine}, strand},
	{"part", []Assurance{Crash, Byzantine}, part},
	{"power", []Assurance{Crash, Byzantine}, losePower},
	{"split", []Assurance{Crash}, split},
	{"wipe", []Assurance{Crash, Byzantine}, wipe},
	{"rot", []Assurance{Crash, Byzantine}, rot},
	{"rewind", []Assurance{Byzantine}, rewind},
	{"twin", []Assurance{Byzantine}, haunting},
}

// lies says whether the fault makes a liar of a member.
func (f Fault) lies() bool { return !slices.Contains(f.Stand, Crash) }

func some(c *Cluster, r *rand.Rand) []*Node {
	count := []int{1, 1, 2, len(c.Nodes)}[r.Intn(4)]
	nodes := make([]*Node, 0, count)
	for _, i := range r.Perm(len(c.Nodes))[:count] {
		nodes = append(nodes, c.Nodes[i])
	}
	return nodes
}

func names(nodes []*Node) string {
	all := make([]string, len(nodes))
	for i, n := range nodes {
		all[i] = fmt.Sprintf("n%d", n.ID)
	}
	slices.Sort(all)
	return strings.Join(all, " ")
}

func start(c *Cluster, nodes []*Node) func() error {
	return func() error {
		for _, n := range nodes {
			if err := c.Start(n); err != nil {
				return err
			}
		}
		return nil
	}
}

// mortal are nodes that may die at once: fewer than a quorum under
// Interval, whose nodes hold the last writes in their processes alone.
func mortal(c *Cluster, r *rand.Rand) []*Node {
	nodes := some(c, r)
	if c.Keep == Interval {
		return nodes[:1]
	}
	return nodes
}

func killSome(c *Cluster, r *rand.Rand) (string, func() error) {
	nodes := mortal(c, r)
	for _, n := range nodes {
		n.Kill()
	}
	return names(nodes), start(c, nodes)
}

func pauseSome(c *Cluster, r *rand.Rand) (string, func() error) {
	nodes := some(c, r)
	for _, n := range nodes {
		n.Pause()
	}
	return names(nodes), func() error {
		for _, n := range nodes {
			n.Resume()
		}
		return nil
	}
}

// strand leaves one node without a quorum for longer than it waits for one
// to come back. Its operator still gets an answer to each line: that a write
// did not go through, and then help.
func strand(c *Cluster, r *rand.Rand) (string, func() error) {
	left := c.Nodes[r.Intn(len(c.Nodes))]
	others := slices.DeleteFunc(slices.Clone(c.Nodes), func(n *Node) bool { return n == left })
	for _, n := range others {
		n.Pause()
	}
	_, failed := left.Ask("put stranded 1\nhelp", "commands:", 1)
	return names([]*Node{left}), func() error {
		for _, n := range others {
			n.Resume()
		}
		return failed
	}
}

// black takes the power of the nodes. The processes die together before any
// disk goes back: one that lived on would hear of what another is about to
// forget.
func black(nodes []*Node) (failed error) {
	for _, n := range nodes {
		n.Kill()
	}
	for _, n := range nodes {
		failed = errors.Join(failed, n.LosePower())
	}
	return failed
}

func losePower(c *Cluster, r *rand.Rand) (string, func() error) {
	nodes := mortal(c, r)
	failed := black(nodes)
	return names(nodes), func() error {
		return errors.Join(failed, start(c, nodes)())
	}
}

// lose has one node come back after its disk lost something. The others may
// fail again only once that node holds all of its shards again: no cluster
// stands the loss of two disks at once. Nor does a Byzantine one stand another
// fault before the operators gave that node a new key in each committee.
func lose(c *Cluster, r *rand.Rand, what func(*Disk) error) (string, func() error) {
	n := c.Nodes[r.Intn(len(c.Nodes))]
	n.Kill()
	failed := what(n.disk)
	return names([]*Node{n}), func() error {
		if err := errors.Join(failed, c.Start(n)); err != nil {
			return err
		}
		if c.Stands == Byzantine {
			return c.reseat(n, time.Minute)
		}
		return c.whole(n, time.Minute)
	}
}

// wipe leaves a node nothing but its secret.
func wipe(c *Cluster, r *rand.Rand) (string, func() error) {
	return lose(c, r, (*Disk).Wipe)
}

// rot changes one bit of each log of a node, somewhere.
func rot(c *Cluster, r *rand.Rand) (string, func() error) {
	return lose(c, r, func(d *Disk) error { return d.Rot(r) })
}

// part cuts the network between nodes, and never between a node and its
// clients: whole halves, or one direction only, or a single link.
func part(c *Cluster, r *rand.Rand) (string, func() error) {
	hosts := make([]string, len(c.Nodes))
	shown := make([]string, len(c.Nodes))
	for i, at := range r.Perm(len(c.Nodes)) {
		hosts[i], shown[i] = c.Nodes[at].host, fmt.Sprintf("n%d", c.Nodes[at].ID)
	}
	alone := 1 + r.Intn(len(hosts)/2)
	some, others := hosts[:alone], hosts[alone:]
	what := strings.Join(shown[:alone], " ")
	switch r.Intn(4) {
	case 0:
		what += " from the rest"
		c.Network.Cut(both(some, others)...)
	case 1:
		what = shown[0] + " from " + shown[1]
		c.Network.Cut(both(hosts[:1], hosts[1:2])...)
	case 2:
		what = "what the rest gets from " + what
		c.Network.Cut(from(some, others)...)
	default:
		what = "what the rest sends " + what
		c.Network.Cut(from(others, some)...)
	}
	return what, func() error {
		c.Network.Mend()
		return nil
	}
}

// split has the leaders cut a shard in two: once among the keys of
// `oleaph client`, else among the slots of the Redis keys.
func split(c *Cluster, r *rand.Rand) (string, func() error) {
	line := fmt.Sprintf("split slot %d", 1+r.Intn(16383))
	if r.Intn(3) == 0 {
		line = "split t" + string(rune('0'+r.Intn(10)))
	}
	c.Tell(line)
	return line, func() error { return nil }
}

// Storm breaks a cluster and says so.
type Storm struct {
	cluster *Cluster
	random  *rand.Rand
	say     func(string, ...any)
}

// Rage breaks and mends the cluster with random faults until stop, then
// leaves it whole.
func (s Storm) Rage(faults []Fault, stop <-chan struct{}) error {
	wait := func(least, most time.Duration) bool {
		select {
		case <-stop:
			return false
		case <-time.After(least + time.Duration(s.random.Int63n(int64(most-least)))):
			return true
		}
	}
	for wait(500*time.Millisecond, 4*time.Second) {
		fault := faults[s.random.Intn(len(faults))]
		what, mend := fault.Break(s.cluster, s.random)
		s.say("%s: %s", fault.Name, what)
		wait(200*time.Millisecond, 5*time.Second)
		if err := mend(); err != nil {
			return fmt.Errorf("mending %s of %s: %w", fault.Name, what, err)
		}
		s.say("%s: mended", fault.Name)
	}
	return nil
}

// Darken has every node lose power at once, with the writes of up to a
// minute in memory only: more than Interval stands.
func (s Storm) Darken() error {
	time.Sleep(8 * time.Second)
	err := black(s.cluster.Nodes)
	s.say("power: every node")
	err = errors.Join(err, start(s.cluster, s.cluster.Nodes)())
	time.Sleep(4 * time.Second)
	return err
}
