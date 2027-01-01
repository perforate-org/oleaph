package oleaph

import (
	"encoding/binary"
	"errors"
	"time"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
)

// Task is what an app does later, in a call of its own.
type Task[A any] struct {
	name string
	held held[A]
}

// NewTask declares the task name, which runs run. Declare it once, in a variable of the package.
//
//	var remind = oleaph.NewTask("remind", func(r Reminder) { … })
//
//	remind.After(time.Hour, Reminder{Of: "milk"})
//
// It runs once, on every replica alike, whatever machine dies until then. If it panics, none of its
// writes apply, and it is not run again. What waits still runs once the app has a new version, so keep
// its name and what it can read, for as long as any wait.
func NewTask[A any](name string, run func(A)) Task[A] {
	t := Task[A]{"task:" + name, heldAs[A]()}
	calls.Declare(t.name, calls.OfShard(func(args [][]byte) ([]byte, error) {
		context, err := fired(args)
		if err != nil {
			return nil, err
		}
		run(t.held.read([]byte(t.name), context))
		return nil, nil
	}))
	return t
}

// After runs it with a once so much time has passed since this call: right after the call, if d is zero.
// It is a write.
func (t Task[A]) After(d time.Duration, a A) {
	at := host.DB.Now()
	if d > 0 {
		at += millisOf(d)
	}
	t.set(at, a)
}

// At runs it with a at a moment, or right after this call if that has passed. It is a write.
func (t Task[A]) At(moment time.Time, a A) { t.set(millisAt(moment), a) }

func (t Task[A]) set(at uint64, a A) {
	host.DB.Send(host.Timer{Handling: host.Handling{Handler: t.name, Context: t.held.bytes(a)}, At: at})
}

func millisAt(moment time.Time) uint64 { return uint64(max(moment.UnixMilli(), 0)) }

// firedTag is what the procedure that a timer names is given after its context.
const firedTag = 9

// fired is the context of the timer that args are of.
func fired(args [][]byte) (context []byte, err error) {
	if len(args) != 2 || len(args[1]) != 1 || args[1][0] != firedTag {
		return nil, errors.New("the call is not of a timer")
	}
	return args[0], nil
}

// Job is what an app does every so often, from when it is started until it is stopped.
type Job struct {
	name   string
	period uint64
}

// Each job's generation while it runs, and how many times each was started: what the SDK for
// JavaScript keeps too.
var (
	running = NewMap[string, uint64]("oleaph.every")
	started = NewMap[string, int64]("oleaph.every.started")
)

// The procedures that a job's timers call begin so.
const (
	tick = "every:tick:"
	turn = "every:run:"
)

// Every declares the job name, which runs run once in each period. Declare it once, in a variable of
// the package, and start it in a call that writes.
//
//	var sweeping = oleaph.Every("sweep", time.Minute, sweep)
//
//	sweeping.Start()
//
// A run is given the moment that it was due. Each is a call of its own, so one that panics fails by
// itself, and the next still comes. After a time in which nothing ran, it goes on with the next moment
// that is due, and makes up for none.
func Every(name string, period time.Duration, run func(due time.Time)) Job {
	j := Job{name, millisOf(period)}
	calls.Declare(tick+name, calls.OfShard(j.due(func(at due) {
		j.set(turn, at)
		j.set(tick, due{at.generation, j.after(at.moment)})
	})))
	calls.Declare(turn+name, calls.OfShard(j.due(func(at due) { run(time.UnixMilli(int64(at.moment))) })))
	return j
}

// Running says whether it is started.
func (j Job) Running() bool {
	_, is := running.Get(j.name)
	return is
}

// Start starts it, unless it is started: it runs first one period from now.
func (j Job) Start() { j.start(host.DB.Now() + j.period) }

// StartAt starts it, unless it is started: it runs first at that moment.
func (j Job) StartAt(first time.Time) { j.start(millisAt(first)) }

func (j Job) start(first uint64) {
	if j.Running() {
		return
	}
	generation := uint64(Add(started, j.name, 1))
	running.Put(j.name, generation)
	j.set(tick, due{generation, first})
}

// Stop stops it. Start starts it again.
func (j Job) Stop() { running.Delete(j.name) }

// after is the next moment due after at that is still to come.
func (j Job) after(at uint64) uint64 {
	now, next := host.DB.Now(), at+j.period
	if next > now {
		return next
	}
	return now + j.period - (now-at)%j.period
}

// due is a moment that a job runs at, if it was not stopped since it was started for that time.
type due struct{ generation, moment uint64 }

const dueSize = 16

func (j Job) set(which string, at due) {
	context := binary.BigEndian.AppendUint64(nil, at.generation)
	context = binary.BigEndian.AppendUint64(context, at.moment)
	host.DB.Send(host.Timer{Handling: host.Handling{Handler: which + j.name, Context: context}, At: at.moment})
}

// due is the procedure that a timer of the job calls, which does what is due if that still stands.
func (j Job) due(do func(due)) calls.Procedure {
	return func(args [][]byte) ([]byte, error) {
		context, err := fired(args)
		if err != nil {
			return nil, err
		}
		if len(context) != dueSize {
			return nil, errors.New("the timer is not of a job")
		}
		at := due{binary.BigEndian.Uint64(context), binary.BigEndian.Uint64(context[8:])}
		if generation, is := running.Get(j.name); is && generation == at.generation {
			do(at)
		}
		return nil, nil
	}
}
