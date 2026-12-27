package main

import (
	"cmp"
	"fmt"
	"slices"
	"strings"

	"github.com/pingcap/tipocket/pkg/elle/core"
	listappend "github.com/pingcap/tipocket/pkg/elle/list_append"
	rwregister "github.com/pingcap/tipocket/pkg/elle/rw_register"
	"github.com/pingcap/tipocket/pkg/elle/txn"
)

// Kind is what the keys of a history of transactions hold.
type Kind int

const (
	// Lists hold every number appended.
	Lists Kind = iota
	// Values hold the last number written.
	Values
)

// none stands for no value yet: a number that no client writes.
const none = 0

// founding is a transaction before all others that writes none to every key
// of theirs. Elle's port knows of only one value of a key that it came after
// nothing; with a write of nothing, each that was written over it counts.
func founding(events []Event[Act]) Event[Act] {
	first, seen := Event[Act]{Call: -2, Return: -1}, map[string]bool{}
	for _, e := range events {
		for _, act := range e.Steps {
			if !seen[act.Key] {
				seen[act.Key] = true
				first.Steps = append(first.Steps, Act{Key: act.Key, Change: true, Number: none})
			}
		}
	}
	return first
}

func (k Kind) mop(act Act, known bool) core.Mop {
	mop := core.Mop{T: core.MopTypeRead, M: map[string]any{"key": act.Key, "value": nil}}
	switch {
	case act.Change && k == Lists:
		return core.Append(act.Key, act.Number)
	case act.Change:
		mop.T = core.MopTypeWrite
		mop.M["value"] = rwregister.NewInt(act.Number)
	case k == Lists && known:
		mop.M["value"] = act.Seen
	case k == Values && known && len(act.Seen) > 0:
		mop.M["value"] = rwregister.NewInt(act.Seen[0])
	case k == Values && known:
		mop.M["value"] = rwregister.NewInt(none)
	case k == Values:
		mop.M["value"] = rwregister.NewNil()
	}
	return mop
}

// Order is how much of time a history of transactions must respect.
type Order int

const (
	// Any asks for some serial order of the transactions.
	Any Order = iota
	// RealTime asks that the order also keep one that ended before another
	// began ahead of it.
	RealTime
)

// Serializable checks the history with Elle, and explains each anomaly.
func Serializable(kind Kind, events []Event[Act], order Order) (anomalies map[string][]string) {
	if kind == Values {
		events = append([]Event[Act]{founding(events)}, events...)
	}
	history := kind.history(events)
	options := txn.Opts{ConsistencyModels: []core.ConsistencyModelName{"serializable"}}
	if order == RealTime {
		options.ConsistencyModels[0] = "strict-serializable"
	}
	var result txn.CheckResult
	if kind == Lists {
		result = listappend.Check(options, history)
	} else {
		result = rwregister.Check(options, history, rwregister.GraphOption{WfrKeys: true})
	}
	anomalies = map[string][]string{}
	for _, name := range result.AnomalyTypes {
		for _, anomaly := range result.Anomalies[name] {
			anomalies[name] = append(anomalies[name], describe(anomaly))
		}
	}
	return anomalies
}

// history is what happened as Elle reads it: every call and every return,
// in the order of time.
func (k Kind) history(events []Event[Act]) core.History {
	type end struct {
		at int64
		op core.Op
	}
	ends := make([]end, 0, 2*len(events))
	for i, e := range events {
		called := make([]core.Mop, len(e.Steps))
		returned := make([]core.Mop, len(e.Steps))
		for j, act := range e.Steps {
			called[j] = k.mop(act, false)
			returned[j] = k.mop(act, e.Outcome == Done)
		}
		result := map[Outcome]core.OpType{Done: core.OpTypeOk, Failed: core.OpTypeFail, Unknown: core.OpTypeInfo}[e.Outcome]
		// Each transaction is a process of its own, so that one whose end
		// nobody knows holds up no other.
		ends = append(ends,
			end{e.Call, core.Op{Type: core.OpTypeInvoke, Value: &called}.WithProcess(i)},
			end{e.Return, core.Op{Type: result, Value: &returned}.WithProcess(i)})
	}
	slices.SortStableFunc(ends, func(a, b end) int { return cmp.Compare(a.at, b.at) })
	history := make(core.History, len(ends))
	for i, e := range ends {
		history[i] = e.op.WithIndex(i)
	}
	return history
}

// describe says what an anomaly is made of: of a cycle, each transaction and
// how the next depends on it. Elle's own words for one are not ported.
func describe(anomaly core.Anomaly) string {
	cycle, ok := anomaly.(core.CycleExplainerResult)
	if !ok {
		return fmt.Sprint(anomaly)
	}
	var out strings.Builder
	for i, op := range cycle.Circle.Path {
		fmt.Fprintf(&out, "  %s\n", op.String())
		if i < len(cycle.Steps) {
			fmt.Fprintf(&out, "    then, by %s,\n", cycle.Steps[i].Result.Type())
		}
	}
	return out.String()
}
