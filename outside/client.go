package main

import (
	"math/rand"
	"sync"
	"time"
)

// Client is one user: one operation at a time, through one door until that fails.
type Client struct {
	ID      int
	cluster *Cluster
	random  *rand.Rand
	conn    *Conn
	door    Door
	say     func(error)
}

// Crowd is what the clients of a cluster have in common.
type Crowd struct {
	cluster *Cluster
	seed    int64
	// say is told of every error a client gets.
	say func(error)
}

// Clients are count of them, numbered from first on. They take the doors in
// turn, so that each door has one when there are as many clients: what a node
// tells nobody, no judge can hear.
func (w Crowd) Clients(first, count int) []*Client {
	clients := make([]*Client, count)
	for i := range clients {
		id := first + i
		clients[i] = &Client{
			ID:      id,
			cluster: w.cluster,
			random:  rand.New(rand.NewSource(w.seed + int64(id))),
			door:    w.cluster.Doors[i%len(w.cluster.Doors)],
			say:     w.say,
		}
	}
	return clients
}

// number is one that no other change writes, and never none.
func (c *Client) number(turn, step int) int { return (c.ID+1)*1_000_000 + turn*10 + step }

// connected is the client's connection, or nil after a pause when the door
// it tried is shut: nothing was asked then, and it tries another next.
func (c *Client) connected() *Conn {
	if c.conn == nil {
		conn, err := c.door.Open(c.cluster.Stands.patience())
		if err != nil {
			c.turn()
			time.Sleep(50 * time.Millisecond)
			return nil
		}
		c.conn = conn
	}
	return c.conn
}

// turn has the client go to any of the doors next.
func (c *Client) turn() {
	doors := c.cluster.Doors
	c.door = doors[c.random.Intn(len(doors))]
}

// drop gives the connection up after an error: an answer still on its way
// would be taken for the next one's.
func (c *Client) drop(err error) {
	c.say(err)
	c.conn.Close()
	c.conn = nil
	c.turn()
}

func each(clients []*Client, stop <-chan struct{}, turn func(c *Client, r *rand.Rand, turn int)) {
	var all sync.WaitGroup
	for _, c := range clients {
		all.Add(1)
		go func() {
			defer all.Done()
			for i := 0; ; i++ {
				select {
				case <-stop:
					return
				default:
					turn(c, c.random, i)
				}
			}
		}()
	}
	all.Wait()
}

// insist asks again until an answer comes, for a read once the cluster is
// whole: what it is not told then is no broken promise, only unchecked.
func insist(ask func() Outcome) {
	for range 20 {
		if ask() == Done {
			return
		}
	}
}
