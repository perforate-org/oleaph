package main

import (
	"errors"
	"fmt"
	"math/rand"
	"os"
	"path/filepath"
	"time"
)

// liar is the one member of a Byzantine cluster that may lie. All lies of
// a run are its own: the committee stands one liar, not two.
func (c *Cluster) liar() *Node { return c.Nodes[len(c.Nodes)-1] }

// keep copies the files of a node that does not run to dir.
func (n *Node) keep(dir string) error {
	if err := os.RemoveAll(dir); err != nil {
		return err
	}
	return run("cp", "-a", n.disk.Dir, dir)
}

// rewind has the node wake up as it was before: it forgot what it said
// since, and may say otherwise.
func rewind(c *Cluster, r *rand.Rand) (string, func() error) {
	n := c.liar()
	past := filepath.Join(c.Dir, "past")
	n.Kill()
	failed := errors.Join(n.keep(past), c.Start(n))
	length := time.Duration(500+r.Intn(4000)) * time.Millisecond
	time.Sleep(length)
	n.Kill()
	failed = errors.Join(failed, n.disk.fill(past), c.Start(n))
	return fmt.Sprintf("n%d by %v", n.ID, length), func() error { return failed }
}

// twin starts another node with the keys of n and all it remembers.
func (c *Cluster) twin(n *Node) (*Node, error) {
	dir := filepath.Join(c.Dir, fmt.Sprintf("n%d-twin", n.ID))
	if err := n.keep(dir); err != nil {
		return nil, err
	}
	log, err := os.OpenFile(dir+".log", os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		return nil, err
	}
	return &Node{ID: n.ID, host: fmt.Sprintf("127.0.%d.%d", c.Net, 10+n.ID), key: n.key, disk: &Disk{Dir: dir}, log: log}, nil
}

// haunt has the network take what hosts send n to its twin, and what
// neither should say to whom the other speaks to nowhere.
func (c *Cluster) haunt(n, twin *Node, haunted, rest []string) {
	for _, host := range haunted {
		c.Network.Bend(Way{host, n.host}, twin.host)
	}
	c.Network.Cut(both([]string{n.host}, haunted)...)
	c.Network.Cut(both([]string{twin.host}, rest)...)
}

// haunting runs the liar twice: each of the two says one thing to some
// members, and knows nothing of what the other says to the rest.
func haunting(c *Cluster, r *rand.Rand) (string, func() error) {
	n := c.liar()
	n.Kill()
	twin, failed := c.twin(n)
	if failed != nil {
		return "", func() error { return failed }
	}
	var haunted, rest []string
	others := r.Perm(len(c.Nodes) - 1)
	share := 1 + r.Intn(len(others)-1)
	for i, at := range others {
		if i < share {
			haunted = append(haunted, c.Nodes[at].host)
		} else {
			rest = append(rest, c.Nodes[at].host)
		}
	}
	c.haunt(n, twin, haunted, rest)
	failed = errors.Join(c.Start(n), c.Start(twin))
	// A twin that ended at once told nobody a lie.
	time.Sleep(time.Duration(2+r.Intn(6)) * time.Second)
	return fmt.Sprintf("n%d, another to %v", n.ID, haunted), func() error {
		if twin.Died() {
			failed = errors.Join(failed, fmt.Errorf("the twin of node %d ended by itself: see its log", n.ID))
		}
		twin.Kill()
		_ = twin.log.Close()
		c.Network.Mend()
		return failed
	}
}

// Fork has two members of four lie, one more than a Byzantine cluster
// stands: each of the others is told another story, with a quorum for it.
func (s Storm) Fork() error {
	c := s.cluster
	time.Sleep(4 * time.Second)
	one, other := c.Nodes[0], c.Nodes[1]
	c.Network.Cut(both([]string{one.host}, []string{other.host})...)
	var failed error
	var twins []*Node
	for _, n := range c.Nodes[2:] {
		n.Kill()
		twin, err := c.twin(n)
		if err != nil {
			return err
		}
		twins = append(twins, twin)
		c.haunt(n, twin, []string{other.host}, []string{one.host})
	}
	for i, twin := range twins {
		n, beside := c.Nodes[2+i], twins[1-i]
		c.haunt(c.Nodes[3-i], beside, []string{twin.host}, []string{n.host})
	}
	for i, twin := range twins {
		failed = errors.Join(failed, c.Start(c.Nodes[2+i]), c.Start(twin))
	}
	s.say("twin: n3 and n4, others to n%d", other.ID)
	time.Sleep(15 * time.Second)
	for _, twin := range twins {
		twin.Kill()
		_ = twin.log.Close()
	}
	// What the twins told is not taken back: node 2 stays with its story.
	return failed
}
