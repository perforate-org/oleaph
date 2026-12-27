package main

import (
	"net"
	"testing"
	"time"
)

// echo answers every packet to host with the host's name.
func echo(t *testing.T, host string) {
	t.Helper()
	conn := listen(t, host)
	go func() {
		packet := make([]byte, 64)
		for {
			_, from, err := conn.ReadFromUDPAddrPort(packet)
			if err != nil {
				return
			}
			_, _ = conn.WriteToUDPAddrPort([]byte(host), from)
		}
	}()
}

func listen(t *testing.T, host string) *net.UDPConn {
	t.Helper()
	addr, err := net.ResolveUDPAddr("udp", net.JoinHostPort(host, inner))
	if err != nil {
		t.Fatal(err)
	}
	conn, err := net.ListenUDP("udp", addr)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = conn.Close() })
	return conn
}

func TestTheNetworkCutsAndBends(t *testing.T) {
	const a, b, twin = "127.0.76.1", "127.0.76.2", "127.0.76.12"
	network := NewNetwork()
	defer network.Close()
	if err := network.Serve(b); err != nil {
		t.Fatal(err)
	}
	echo(t, b)
	echo(t, twin)
	sender := listen(t, a)
	to, err := net.ResolveUDPAddr("udp", net.JoinHostPort(b, outer))
	if err != nil {
		t.Fatal(err)
	}
	answered := func() string {
		if _, err := sender.WriteToUDP([]byte("who?"), to); err != nil {
			t.Fatal(err)
		}
		if err := sender.SetReadDeadline(time.Now().Add(200 * time.Millisecond)); err != nil {
			t.Fatal(err)
		}
		packet := make([]byte, 64)
		size, from, err := sender.ReadFromUDP(packet)
		if err != nil {
			return ""
		}
		if from.String() != to.String() {
			t.Errorf("an answer from %v", from)
		}
		return string(packet[:size])
	}
	for _, c := range []struct {
		name string
		do   func()
		want string
	}{
		{"whole", func() {}, b},
		{"cut there", func() { network.Cut(Way{a, b}) }, ""},
		{"mended", network.Mend, b},
		{"cut back", func() { network.Cut(Way{b, a}) }, ""},
		{"mended again", network.Mend, b},
		{"bent", func() { network.Bend(Way{a, b}, twin) }, twin},
		{"the bent way cut", func() { network.Cut(Way{twin, a}) }, ""},
	} {
		c.do()
		if got := answered(); got != c.want {
			t.Errorf("%s: %q answers, not %q", c.name, got, c.want)
		}
	}
}
