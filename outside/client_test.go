package main

import "testing"

func TestEachDoorHasAClient(t *testing.T) {
	cluster := &Cluster{Doors: []Door{{addr: "a"}, {addr: "b"}, {addr: "c"}}}
	at := map[string]int{}
	for _, c := range (Crowd{cluster: cluster, seed: 7}).Clients(100, 6) {
		at[c.door.addr]++
	}
	for _, door := range cluster.Doors {
		if at[door.addr] != 2 {
			t.Errorf("%d of 6 clients start at door %s of 3", at[door.addr], door.addr)
		}
	}
}
