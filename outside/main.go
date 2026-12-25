// Command outside runs a few real nodes, breaks them, and asks whether what
// their clients saw keeps the promises of the README. See README.md.
package main

import (
	"fmt"
	"math/rand"
	"os"
	"slices"
	"strings"
	"sync"
	"time"
)

func main() {
	a, err := ask()
	if err == nil {
		err = a.run()
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "outside:", err)
		os.Exit(1)
	}
}

func (a asked) run() error {
	if a.purpose == Again {
		seen, err := Load(a.Dir)
		if err != nil {
			return err
		}
		return a.purpose.conclude(seen.judge())
	}
	fmt.Printf("seed %d, in %s\n", a.seed, a.Dir)
	seen, found, err := a.torture()
	if err == nil {
		err = seen.Save(a.Dir)
	}
	if err != nil {
		return err
	}
	return a.purpose.conclude(append(found, seen.judge()...))
}

func say(format string, args ...any) {
	fmt.Printf("%7.2fs %s\n", time.Since(began).Seconds(), fmt.Sprintf(format, args...))
}

// torture runs clients against a cluster while it breaks: what they saw,
// and what went wrong with the nodes themselves.
func (a asked) torture() (seen *Seen, found []string, err error) {
	cluster, err := Found(a.Shape)
	if cluster != nil {
		defer cluster.Close()
	}
	if err != nil {
		return nil, nil, err
	}
	seen = &Seen{}
	told := &told{count: map[string]int{}}
	crowd := Crowd{cluster: cluster, seed: a.seed, say: told.add}
	work := seen.work(crowd)
	if err := a.breaks(cluster); err != nil {
		return nil, nil, err
	}
	work.stop()

	liar := a.liar(cluster)
	for _, n := range cluster.Nodes {
		if n != liar && n.Died() {
			found = append(found, fmt.Sprintf("node %d ended by itself: see its log", n.ID))
		}
	}
	if err := cluster.Recovered(liar); err != nil {
		found = append(found, err.Error())
	} else {
		work.lastly()
	}
	told.tell()
	return seen, found, nil
}

// liar is the node that lies in this run, or nil.
func (a asked) liar(c *Cluster) *Node {
	if slices.ContainsFunc(a.faults, Fault.lies) {
		return c.liar()
	}
	return nil
}

func (a asked) breaks(cluster *Cluster) error {
	storm := Storm{cluster: cluster, random: rand.New(rand.NewSource(a.seed)), say: say}
	switch {
	case a.purpose == Prove && a.Stands == Byzantine:
		return storm.Fork()
	case a.purpose == Prove:
		return storm.Darken()
	case len(a.faults) == 0:
		time.Sleep(a.length)
		return nil
	default:
		enough := make(chan struct{})
		time.AfterFunc(a.length, func() { close(enough) })
		return storm.Rage(a.faults, enough)
	}
}

// told counts what clients were told instead of an answer.
type told struct {
	mutex sync.Mutex
	count map[string]int
}

func (t *told) add(err error) {
	t.mutex.Lock()
	defer t.mutex.Unlock()
	text := err.Error()
	if strings.Contains(text, "->") {
		text = "network:" + text[strings.LastIndex(text, ":")+1:]
	}
	t.count[text]++
}

func (t *told) tell() {
	for text, count := range t.count {
		say("clients were told %d times: %s", count, text)
	}
}
