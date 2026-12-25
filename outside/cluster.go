package main

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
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
	Keep    Durability
	// Net has the nodes at 127.0.Net.1 to 3.
	Net int
}

// Cluster is three nodes and the keys of the clients they trust.
type Cluster struct {
	Shape
	Nodes   []*Node
	clients []string
}

func (s Shape) clientDir(i int) string { return filepath.Join(s.Dir, fmt.Sprintf("client%d", i)) }

// keyOf is the public key of the node or client at dir, made if new.
func (s Shape) keyOf(dir string) (string, error) {
	out, err := exec.Command(s.Binary, "key", dir).Output()
	if err != nil {
		return "", fmt.Errorf("the key of %s: %w", dir, err)
	}
	return strings.TrimSpace(string(out)), nil
}

// Found starts a cluster of three nodes, and waits until it takes writes.
func Found(s Shape) (*Cluster, error) {
	c := &Cluster{Shape: s}
	for i := range s.Clients {
		key, err := s.keyOf(s.clientDir(i))
		if err != nil {
			return nil, err
		}
		c.clients = append(c.clients, key)
	}
	for id := 1; id <= 3; id++ {
		n, err := s.newNode(id)
		if err != nil {
			return c, err
		}
		c.Nodes = append(c.Nodes, n)
	}
	err := errors.Join(c.Start(c.Nodes[0], "--found"), c.Start(c.Nodes[1]), c.Start(c.Nodes[2]))
	if err == nil {
		err = c.AwaitWrites(60 * time.Second)
	}
	if err == nil && s.Keep != Sync {
		c.Tell(s.Keep.line())
		// Each node hears of it within five seconds.
		time.Sleep(6 * time.Second)
	}
	return c, err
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
	args := []string{"run", "--id", fmt.Sprint(n.ID), "--dir", n.disk.Dir, "--listen", n.host + ":7000", "--redis", n.Redis()}
	for _, other := range c.Nodes {
		if other != n {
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

// AwaitWrites waits until every node has taken a write from a client.
func (c *Cluster) AwaitWrites(limit time.Duration) error {
	deadline := time.Now().Add(limit)
	for _, n := range c.Nodes {
		for err := n.write(); err != nil; err = n.write() {
			if time.Now().After(deadline) {
				return fmt.Errorf("node %d takes no write after %v without a fault: %w", n.ID, limit, err)
			}
			time.Sleep(100 * time.Millisecond)
		}
	}
	return nil
}

// Close ends every process and gives its disk back.
func (c *Cluster) Close() {
	for _, n := range c.Nodes {
		n.Kill()
		n.disk.Close()
		_ = n.log.Close()
	}
}

// Transact runs `oleaph client` once: its operations are one transaction.
func (c *Cluster) Transact(client int, operations []string, limit time.Duration) (string, error) {
	args := []string{"client", "--dir", c.clientDir(client)}
	for _, n := range c.Nodes {
		args = append(args, "--peer", n.peer())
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
