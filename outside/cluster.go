package main

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"
)

// Shape is what a cluster is made of.
type Shape struct {
	// Binary is the path of `oleaph`.
	Binary string
	// Dir is an empty directory for the nodes and clients.
	Dir string
	// Clients is how many keys of clients the nodes trust.
	Clients int
	Medium  Medium
	Stands  Assurance
	Keep    Durability
	// Net has the nodes at 127.0.Net.1 and on.
	Net int
}

// Cluster is a few nodes and the keys of the clients they trust.
type Cluster struct {
	Shape
	Nodes    []*Node
	Doors    []Door
	Network  *Network
	clients  []string
	gateways []*Gateway
}

func (s Shape) clientDir(i int) string { return filepath.Join(s.Dir, fmt.Sprintf("client%d", i)) }

// keyOf is the public key of the node or client at dir, made if new: the
// one it speaks to others with, unless which says another.
func (s Shape) keyOf(dir string, which ...string) (string, error) {
	out, err := exec.Command(s.Binary, append([]string{"key", dir}, which...)...).Output()
	if err != nil {
		return "", fmt.Errorf("the key of %s: %w", dir, err)
	}
	return strings.TrimSpace(string(out)), nil
}

// Found starts a cluster, and waits until it takes writes.
func Found(s Shape) (*Cluster, error) {
	c := &Cluster{Shape: s, Network: NewNetwork()}
	for i := range s.Clients + gateways {
		key, err := s.keyOf(s.clientDir(i))
		if err != nil {
			return nil, err
		}
		c.clients = append(c.clients, key)
	}
	for id := 1; id <= s.Stands.size(); id++ {
		n, err := s.newNode(id)
		if err != nil {
			return c, err
		}
		c.Nodes = append(c.Nodes, n)
		if err := c.Network.Serve(n.host); err != nil {
			return c, err
		}
	}
	found := c.foundCrash
	if s.Stands == Byzantine {
		found = c.foundByzantine
	}
	return c, found()
}

func (c *Cluster) startAll() error {
	failed := c.Start(c.Nodes[0], "--found")
	for _, n := range c.Nodes[1:] {
		failed = errors.Join(failed, c.Start(n))
	}
	return failed
}

func (c *Cluster) foundCrash() error {
	for _, n := range c.Nodes {
		c.Doors = append(c.Doors, Door{addr: n.Redis(), sight: All, node: n})
	}
	err := c.startAll()
	if err == nil {
		err = c.AwaitWrites(c.Doors, 60*time.Second)
	}
	if err == nil && c.Keep != Sync {
		c.Tell(c.Keep.line())
		// Each node hears of it within five seconds.
		time.Sleep(6 * time.Second)
	}
	return err
}

func (c *Cluster) foundByzantine() error {
	if err := c.charters(); err != nil {
		return err
	}
	if err := c.startAll(); err != nil {
		return err
	}
	for i := range gateways {
		door, err := c.guard(i)
		if err != nil {
			return err
		}
		c.Doors = append(c.Doors, door)
	}
	for _, n := range c.Nodes {
		c.Doors = append(c.Doors, Door{addr: n.Redis(), database: 1, sight: Old, node: n})
	}
	if err := c.AwaitWrites(c.Doors, 60*time.Second); err != nil {
		return err
	}
	return errors.Join(c.estranged(), c.acquaint())
}

func (s Shape) newNode(id int) (*Node, error) {
	disk, err := NewDisk(filepath.Join(s.Dir, fmt.Sprintf("n%d", id)), s.Medium)
	if err != nil {
		return nil, err
	}
	key, err := s.keyOf(disk.Dir)
	if err != nil {
		return nil, err
	}
	log, err := os.Create(filepath.Join(s.Dir, fmt.Sprintf("n%d.log", id)))
	return &Node{ID: id, host: fmt.Sprintf("127.0.%d.%d", s.Net, id), key: key, disk: disk, log: log}, err
}

// Start runs the node's process, unless it runs already.
func (c *Cluster) Start(n *Node, extra ...string) error {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	if n.live != nil {
		return nil
	}
	args := []string{"run", "--id", fmt.Sprint(n.ID), "--dir", n.disk.Dir, "--listen", n.host + ":" + inner, "--redis", n.Redis()}
	if c.Stands == Byzantine {
		args = append(args, "--redis-db", "1="+ledger)
		for _, one := range committees {
			args = append(args, "--bft", c.charter(one.name))
		}
	}
	for _, other := range c.Nodes {
		if other.ID != n.ID {
			args = append(args, "--peer", other.peer())
		}
	}
	for _, key := range c.clients {
		args = append(args, "--client", key)
	}
	cmd := exec.Command(c.Binary, append(args, extra...)...)
	cmd.Stdout, cmd.Stderr = n.log, n.log
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return err
	}
	if err := cmd.Start(); err != nil {
		return err
	}
	n.live, n.stdin = cmd, stdin
	return nil
}

// Tell writes a line to every live node's console. The node that leads the
// shard it is about carries it out.
func (c *Cluster) Tell(line string) {
	for _, n := range c.Nodes {
		n.mutex.Lock()
		if n.live != nil && !n.paused {
			_, _ = io.WriteString(n.stdin, line+"\n")
		}
		n.mutex.Unlock()
	}
}

// whole waits until the node holds again all that its disk lost of each shard
// that the others hold.
func (c *Cluster) whole(n *Node, limit time.Duration) error {
	for deadline := time.Now().Add(limit); ; time.Sleep(200 * time.Millisecond) {
		lacks, err := c.lacks(n)
		if err == nil && len(lacks) == 0 {
			return nil
		}
		if time.Now().After(deadline) {
			return errors.Join(err, fmt.Errorf("n%d does not hold all of its shards again after %v: %v", n.ID, limit, lacks))
		}
	}
}

// lacks are the shards that others hold and the node does not, or not whole.
func (c *Cluster) lacks(n *Node) (lacks []string, err error) {
	own, err := n.Standing()
	if err != nil {
		return nil, err
	}
	for _, other := range c.Nodes {
		held, err := other.Standing()
		if err != nil {
			return nil, err
		}
		for shard := range held {
			if at, ok := own[shard]; !ok || strings.Contains(at, "Lost") {
				lacks = append(lacks, shard)
			}
		}
	}
	return lacks, nil
}

// AwaitWrites waits until each door has taken a write from a client.
func (c *Cluster) AwaitWrites(doors []Door, limit time.Duration) error {
	deadline := time.Now().Add(limit)
	for _, d := range doors {
		for err := d.write(2 * time.Second); err != nil; err = d.write(2 * time.Second) {
			if time.Now().After(deadline) {
				return fmt.Errorf("%s takes no write after %v without a fault (%s): %w", d.addr, limit, stand(doors), err)
			}
			time.Sleep(100 * time.Millisecond)
		}
	}
	return nil
}

// stand says which doors take a write now: where a node's own do and a
// client's do not, the client is what stands still, and not the cluster.
func stand(doors []Door) string {
	said := make([]string, len(doors))
	var asked sync.WaitGroup
	for i, d := range doors {
		asked.Add(1)
		go func() {
			defer asked.Done()
			said[i] = d.addr + " does"
			if d.write(2*time.Second) != nil {
				said[i] = d.addr + " does not"
			}
		}()
	}
	asked.Wait()
	return strings.Join(said, ", ")
}

// Recovered waits until the cluster is whole again, once faults ended. A
// Byzantine one has to do without each member in turn, for which all the
// others must have caught up; or without the one that lied, for good.
func (c *Cluster) Recovered(liar *Node) error {
	const limit = 30 * time.Second
	if c.Stands == Crash {
		return c.AwaitWrites(c.Doors, limit)
	}
	if liar != nil {
		liar.Kill()
		return c.AwaitWrites(c.without(liar), limit)
	}
	for _, n := range c.Nodes {
		n.Pause()
		err := c.AwaitWrites(c.without(n), limit)
		n.Resume()
		if err != nil {
			return fmt.Errorf("without node %d: %w", n.ID, err)
		}
	}
	return c.AwaitWrites(c.Doors, limit)
}

// without are the doors that n does not keep.
func (c *Cluster) without(n *Node) []Door {
	return slices.DeleteFunc(slices.Clone(c.Doors), func(d Door) bool { return d.node == n })
}

// Close ends every process and gives its disk back.
func (c *Cluster) Close() {
	for _, g := range c.gateways {
		g.Close()
	}
	for _, n := range c.Nodes {
		n.Kill()
		n.disk.Close()
		_ = n.log.Close()
	}
	c.Network.Close()
}

// Transact runs `oleaph client` once: its operations are one transaction.
func (c *Cluster) Transact(client int, operations []string, limit time.Duration) (string, error) {
	args := []string{"client", "--dir", c.clientDir(client)}
	if c.Stands == Byzantine {
		for _, one := range committees {
			args = append(args, "--charter", c.charter(one.name))
		}
	} else {
		for _, n := range c.Nodes {
			args = append(args, "--peer", n.peer())
		}
	}
	var out bytes.Buffer
	cmd := exec.Command(c.Binary, append(args, operations...)...)
	cmd.Stdout, cmd.Stderr = &out, &out
	if err := cmd.Start(); err != nil {
		return "", err
	}
	done := make(chan error, 1)
	go func() { done <- cmd.Wait() }()
	select {
	case err := <-done:
		return out.String(), err
	case <-time.After(limit):
		_ = cmd.Process.Kill()
		<-done
		return out.String(), errors.New("no answer in time")
	}
}
