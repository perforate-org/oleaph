package main

import (
	"sync"
	"time"
)

// Outcome is what a client knows of an operation once it stops waiting.
type Outcome int

const (
	// Done took effect, and its answer is known.
	Done Outcome = iota
	// Failed took no effect, by the database's own word.
	Failed
	// Unknown may have taken effect, or may yet.
	Unknown
)

// Event is one operation a client saw through: a transaction of steps.
type Event[S any] struct {
	Client  int
	Call    int64
	Return  int64
	Steps   []S
	Outcome Outcome
}

// History is what every client of a workload saw.
type History[S any] struct {
	mutex  sync.Mutex
	events []Event[S]
}

var began = time.Now()

func now() int64 { return int64(time.Since(began)) }

// Record adds one operation. Clients call it from threads of their own.
func (h *History[S]) Record(e Event[S]) {
	h.mutex.Lock()
	defer h.mutex.Unlock()
	h.events = append(h.events, e)
}

// Events are the operations recorded so far.
func (h *History[S]) Events() []Event[S] {
	h.mutex.Lock()
	defer h.mutex.Unlock()
	return append([]Event[S](nil), h.events...)
}
