package main

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"time"
)

// Sight is what a plain read through a door is sure to see.
type Sight int

const (
	// All of the writes anyone was told were made.
	All Sight = iota
	// Own are those that went through the same door.
	Own
	// Old is a state of some seconds ago, at worst.
	Old
)

// Door is where a cluster answers Redis clients.
type Door struct {
	addr string
	// database is the number of its namespace there.
	database int
	sight    Sight
	// node keeps the door, or none does.
	node *Node
}

// Open connects to it.
func (d Door) Open(limit time.Duration) (*Conn, error) {
	conn, err := Dial(d.addr, limit)
	if err != nil || d.database == 0 {
		return conn, err
	}
	if _, err := conn.Do("SELECT", fmt.Sprint(d.database)); err != nil {
		conn.Close()
		return nil, err
	}
	return conn, nil
}

// write has it take one write.
func (d Door) write(limit time.Duration) error {
	conn, err := d.Open(limit)
	if err != nil {
		return err
	}
	defer conn.Close()
	_, err = conn.Do("SET", "awake", d.addr)
	return err
}

// gateways is how many there are besides the nodes of a Byzantine cluster.
const gateways = 2

// Gateway is a client's own `oleaph redis`, which believes no node.
type Gateway struct {
	live *exec.Cmd
	log  *os.File
}

// guard starts a gateway, and gives its door.
func (c *Cluster) guard(number int) (Door, error) {
	host := fmt.Sprintf("127.0.%d.%d", c.Net, 20+number)
	log, err := os.Create(filepath.Join(c.Dir, fmt.Sprintf("gateway%d.log", number)))
	if err != nil {
		return Door{}, err
	}
	door := Door{addr: host + ":6379", sight: Own}
	cmd := exec.Command(c.Binary, "redis", "--dir", c.clientDir(c.Clients+number),
		"--charter", c.charter(ledger), "--namespace", ledger, "--listen", door.addr)
	cmd.Stdout, cmd.Stderr = log, log
	c.gateways = append(c.gateways, &Gateway{cmd, log})
	return door, cmd.Start()
}

// Close ends it.
func (g *Gateway) Close() {
	if g.live.Process != nil {
		_ = g.live.Process.Kill()
		_ = g.live.Wait()
	}
	_ = g.log.Close()
}
