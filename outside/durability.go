package main

import "fmt"

// Durability is how the nodes keep the writes they answer.
type Durability string

const (
	// Sync has each write on the disks of two nodes before its answer.
	Sync Durability = "sync"
	// Fast does too, and lets clients write in one round trip.
	Fast Durability = "fast"
	// Interval has it in the memory of two nodes, and on disk within a
	// minute: two that die at once may lose it. That is longer than
	// [Storm.Darken] waits, which would lose nothing right after a flush.
	Interval Durability = "interval"
)

// MarshalText writes its name.
func (d Durability) MarshalText() ([]byte, error) { return []byte(d), nil }

// UnmarshalText reads a name.
func (d *Durability) UnmarshalText(text []byte) error {
	switch named := Durability(text); named {
	case Sync, Fast, Interval:
		*d = named
		return nil
	default:
		return fmt.Errorf("no durability is called %q", text)
	}
}

func (d Durability) line() string {
	if d == Interval {
		return "durability default interval 60000"
	}
	return "durability default " + string(d)
}
