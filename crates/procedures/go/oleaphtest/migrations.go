package oleaphtest

import (
	"strconv"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/formats"
	"github.com/perforate-org/oleaph-go/internal/host"
)

// Before has the app write its data, while write runs, as it did before the migration of that number. So
// a test has old data to migrate:
//
//	oleaphtest.Before(2, func() { users.Put("ann", User{"Ann Lee"}) })
//	oleaphtest.Migrate(t)
//
// The changes from that one on need a way back.
func Before(migration int, write func()) {
	host.Here.Older = uint32(migration) - 1
	defer func() { host.Here.Older = 0 }()
	write()
}

// Migrate makes the app's migrations, as the database does once a version of the app runs for everyone.
func Migrate(t interface {
	TB
	Fatal(...any)
}) {
	t.Helper()
	call := func(name string, args [][]byte) {
		t.Helper()
		if _, err := calls.Call(host.Caller{Kind: host.Shard}, name, args); err != nil {
			t.Fatal(err)
		}
	}
	for _, number := range formats.Runs() {
		call(formats.Once, [][]byte{[]byte(strconv.FormatUint(uint64(number), 10))})
	}
	var old [][]byte
	for _, entry := range host.Here.Dump() {
		if of, _ := formats.Of(entry.Key); of != nil && of.Old(entry.Value) {
			old = append(old, entry.Key, entry.Value)
		}
	}
	if len(old) > 0 {
		call(formats.Rewriting, old)
	}
}
