package main

import (
	"errors"
	"net"
	"net/netip"
	"sync"
	"time"
)

const (
	// inner is the port a node listens at.
	inner = "7000"
	// outer is the port the others are told it listens at.
	outer = "8000"
	// quiet is how long nothing goes either way before a flow is forgotten.
	quiet = 30 * time.Second
)

// Way is from one host to another.
type Way struct{ from, to string }

// Network carries every packet that nodes send each other: they know each
// other by an address where it listens. So it can drop what goes one way,
// or take it to another host than it was sent to, and needs no root.
// Clients have no host of their own here, and are never cut off.
type Network struct {
	mutex sync.Mutex
	doors []*net.UDPConn
	flows map[flow]*net.UDPConn
	cut   map[Way]bool
	bent  map[Way]string
}

// flow is from the address of a sender to the host it reaches.
type flow struct {
	from netip.AddrPort
	to   string
}

// NewNetwork is one that nothing is cut off from yet.
func NewNetwork() *Network {
	return &Network{flows: map[flow]*net.UDPConn{}, cut: map[Way]bool{}, bent: map[Way]string{}}
}

// Serve carries what is sent to host.
func (n *Network) Serve(host string) error {
	addr, err := net.ResolveUDPAddr("udp", net.JoinHostPort(host, outer))
	if err != nil {
		return err
	}
	door, err := net.ListenUDP("udp", addr)
	if err != nil {
		return err
	}
	roomy(door)
	n.mutex.Lock()
	n.doors = append(n.doors, door)
	n.mutex.Unlock()
	go n.carry(host, door)
	return nil
}

// roomy asks for as much room for waiting packets as nodes ask for; the
// system grants what it lets anyone have.
func roomy(conn *net.UDPConn) {
	_ = conn.SetReadBuffer(8 << 20)
	_ = conn.SetWriteBuffer(8 << 20)
}

func (n *Network) carry(host string, door *net.UDPConn) {
	packet := make([]byte, 1<<16)
	for {
		size, from, err := door.ReadFromUDPAddrPort(packet)
		if errors.Is(err, net.ErrClosed) {
			return
		}
		if err != nil {
			continue
		}
		if to := n.reached(from, host, door); to != nil {
			_, _ = to.Write(packet[:size])
		}
	}
}

// reached is the connection to the host that a packet to host reaches, or
// nil where the way there is cut.
func (n *Network) reached(from netip.AddrPort, host string, door *net.UDPConn) *net.UDPConn {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	way := Way{from.Addr().String(), host}
	if other, is := n.bent[way]; is {
		way.to = other
	}
	if n.cut[way] {
		return nil
	}
	key := flow{from, way.to}
	if conn, is := n.flows[key]; is {
		_ = conn.SetReadDeadline(time.Now().Add(quiet))
		return conn
	}
	addr, err := net.ResolveUDPAddr("udp", net.JoinHostPort(way.to, inner))
	if err != nil {
		return nil
	}
	conn, err := net.DialUDP("udp", nil, addr)
	if err != nil {
		return nil
	}
	roomy(conn)
	_ = conn.SetReadDeadline(time.Now().Add(quiet))
	n.flows[key] = conn
	go n.answer(key, conn, door)
	return conn
}

// answer carries what comes back on a flow, as from the host its sender
// sent to.
func (n *Network) answer(key flow, conn, door *net.UDPConn) {
	back := Way{key.to, key.from.Addr().String()}
	packet := make([]byte, 1<<16)
	for {
		size, err := conn.Read(packet)
		var slow net.Error
		if errors.Is(err, net.ErrClosed) || errors.As(err, &slow) && slow.Timeout() {
			break
		}
		if err != nil {
			// The node is not there now, and may be again.
			time.Sleep(time.Millisecond)
			continue
		}
		if !n.isCut(back) {
			_, _ = door.WriteToUDPAddrPort(packet[:size], key.from)
		}
	}
	n.mutex.Lock()
	defer n.mutex.Unlock()
	_ = conn.Close()
	delete(n.flows, key)
}

func (n *Network) isCut(way Way) bool {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	return n.cut[way]
}

// Cut drops all that goes these ways.
func (n *Network) Cut(ways ...Way) {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	for _, way := range ways {
		n.cut[way] = true
	}
}

// Bend takes what goes this way to the host other instead.
func (n *Network) Bend(way Way, other string) {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	n.bent[way] = other
}

// Mend lets every packet go where it was sent.
func (n *Network) Mend() {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	clear(n.cut)
	clear(n.bent)
}

// Close carries nothing more.
func (n *Network) Close() {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	for _, door := range n.doors {
		_ = door.Close()
	}
	for _, conn := range n.flows {
		_ = conn.Close()
	}
}

// both are the two ways between each of some hosts and each of others.
func both(some, others []string) []Way {
	return append(from(some, others), from(others, some)...)
}

// from are the ways from each of some hosts to each of others.
func from(some, others []string) (ways []Way) {
	for _, a := range some {
		for _, b := range others {
			ways = append(ways, Way{a, b})
		}
	}
	return ways
}
