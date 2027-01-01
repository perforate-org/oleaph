package oleaphtest_test

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"math/rand/v2"
	"os"
	"slices"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/perforate-org/oleaph-go"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/oleaphtest"
)

var (
	journal = oleaph.NewJournal[[]byte]("j")
	queue   = oleaph.NewQueue[[]byte]("q")
	words   = oleaph.NewJournal[string]("words")
	line    = oleaph.NewQueue[string]("line")
	counts  = oleaph.NewVolume("counts")
	broken  = oleaph.NewVolume("broken")
	shorter = oleaph.NewVolume("shorter")

	// changes is how often a volume of counts was changed.
	changes int
)

func TestMain(m *testing.M) {
	twice := func(once []byte) []byte { return slices.Repeat(once, 2) }
	once := func(twice []byte) []byte { return twice[:len(twice)/2] }
	longer := func(short string) string { return strings.Repeat(short, 3) }
	short := func(longer string) string { return longer[:len(longer)/3] }
	oleaph.Migrate(oleaph.Migrations{
		2: oleaph.Change(journal, twice, once),
		3: oleaph.Change(queue, twice, once),
		4: oleaph.Change(words, longer, short),
		5: oleaph.Change(line, longer, short),
		6: oleaph.Change(words, short, longer),
		7: oleaph.Change(line, short, longer),
		8: oleaph.ChangeVolume(counts, func(v oleaph.Volume) {
			changes++
			old := make([]byte, v.Size())
			v.ReadAt(old, 0)
			v.Grow(v.Pages())
			wide := make([]byte, 2*len(old))
			for at := 0; at < len(old); at += 4 {
				copy(wide[2*at:], old[at:at+4])
			}
			v.WriteAt(wide, 0)
		}),
		9: oleaph.ChangeVolume(broken, func(v oleaph.Volume) {
			v.WriteAt([]byte{9}, 0)
			panic("no such thing")
		}),
		10: oleaph.ChangeVolume(shorter, func(v oleaph.Volume) { v.DropBefore(1) }),
		11: oleaph.Upgrade(game, 2),
		12: oleaph.Upgrade(game, 4),
		13: oleaph.Upgrade(other, 4),
	})
	os.Exit(m.Run())
}

// = docs/app-data.md#what-an-app-keeps
// # all lay it out in the same bytes
func TestRecordsLieAsInEveryLanguage(t *testing.T) {
	var layout struct {
		Steps []struct {
			After  int64
			Append []int
			// Writes is the format that the app writes from then on, once the database has all written in it.
			Writes int
			Pop    int
		}
		Keys []struct {
			Key         string
			Length, Sum int
			Head        string
		}
	}
	said, err := os.ReadFile("../../guest/src/kept/records/layout.json")
	if err == nil {
		err = json.Unmarshal(said, &layout)
	}
	if err != nil {
		t.Fatal(err)
	}
	synctest.Test(t, func(t *testing.T) {
		oleaphtest.Empty(t)
		// The first step tells the moment itself.
		at := time.UnixMilli(0)
		each, oldest := byte(0), 2
		for _, step := range layout.Steps {
			at = at.Add(time.Duration(step.After) * time.Millisecond)
			time.Sleep(time.Until(at))
			var values [][]byte
			for _, length := range step.Append {
				each++
				values = append(values, bytes.Repeat([]byte{each}, 2*length))
			}
			if step.Writes > 0 {
				if oldest = step.Writes + 1; oldest > 3 {
					oleaphtest.Migrate(t)
				}
			}
			oleaphtest.Before(oldest, func() {
				journal.Append(values...)
				queue.Push(values...)
				queue.PopN(step.Pop)
			})
		}
		kept := host.Here.Dump()
		if len(kept) != len(layout.Keys) {
			t.Fatalf("%d keys", len(kept))
		}
		for i, want := range layout.Keys {
			sum := 0
			for _, b := range kept[i].Value {
				sum += int(b)
			}
			value := kept[i].Value
			head := hex.EncodeToString(value[:min(len(value), 64)])
			if hex.EncodeToString(kept[i].Key) != want.Key || len(value) != want.Length || sum != want.Sum || head != want.Head {
				t.Errorf("%x: %d bytes, %d in all, %s\nnot %+v", kept[i].Key, len(value), sum, head, want)
			}
		}
	})
}

func TestRecordsStayWhatTheyAreAsTheirFormatChanges(t *testing.T) {
	oleaphtest.Empty(t)
	var all, waiting []string
	same := func(what string, got, want []string) {
		t.Helper()
		if !slices.Equal(got, want) {
			t.Fatalf("%s: %d records, not %d, or others", what, len(got), len(want))
		}
	}
	read := func() (read []string) {
		for number, value := range words.All() {
			if number != len(read) {
				t.Fatalf("%d is not %d", number, len(read))
			}
			read = append(read, value)
		}
		return read
	}
	random := rand.New(rand.NewPCG(1, 2))
	before := 4
	for range 400 {
		switch random.IntN(3) {
		case 0:
			var values []string
			for range random.IntN(60) {
				length := random.IntN(90)
				if random.IntN(20) == 0 {
					length = 1000 + random.IntN(9000)
				}
				values = append(values, fmt.Sprintf("%0*d", length, len(all)+len(values)))
			}
			oleaphtest.Before(before, func() {
				words.Append(values...)
				line.Push(values...)
			})
			all, waiting = append(all, values...), append(waiting, values...)
		case 1:
			n := random.IntN(70)
			var taken []string
			oleaphtest.Before(before, func() { taken = line.PopN(n) })
			n = min(n, len(waiting))
			same("the queue", taken, waiting[:n])
			waiting = waiting[n:]
		default:
			if before = 4 + random.IntN(5); before == 8 {
				oleaphtest.Migrate(t)
			}
		}
		if front, ok := line.Peek(); line.Len() != len(waiting) || ok && front != waiting[0] {
			t.Fatalf("%d are in line, not %d, or others", line.Len(), len(waiting))
		}
		if len(all) > 0 {
			number := random.IntN(len(all))
			if value, ok := words.Get(number); !ok || value != all[number] {
				t.Fatalf("%d is another", number)
			}
		}
	}
	same("the journal", read(), all)
	oleaphtest.Migrate(t)
	for _, kept := range host.Here.Dump() {
		if value := kept.Value; value[0] != 0xc1 || value[1] != 6 && value[1] != 7 {
			t.Errorf("%x is kept as it was: %x", kept.Key, value[:min(len(value), 9)])
		}
	}
	same("the journal", read(), all)
	same("the queue", line.PopN(len(waiting)), waiting)
}

func TestNoRecordRunsOverPagesThatDoNotLieTogether(t *testing.T) {
	oleaphtest.Empty(t)
	journal, queue := oleaph.NewJournal[[]byte]("whole"), oleaph.NewQueue[[]byte]("whole")
	// The third has no room left before where the first pages end.
	var values [][]byte
	for i, megabytes := range []int{7, 6, 5, 0, 12, 0} {
		value := bytes.Repeat([]byte{byte(i + 1)}, megabytes<<20+1)
		values = append(values, value)
		journal.Append(value)
		queue.Push(value)
	}
	first := map[string]byte{}
	for _, kept := range host.Here.Dump() {
		first[hex.EncodeToString(kept.Key[len(kept.Key)-5:])] = kept.Value[0]
	}
	if _, filled := first["1400000fff"]; filled || first["1400001000"] != 2 || first["1400002000"] != 4 {
		t.Error("they begin in other pages")
	}
	for number, want := range values {
		one, _ := journal.Get(number)
		if other, _ := queue.Pop(); !bytes.Equal(one, want) || !bytes.Equal(other, want) {
			t.Errorf("%d is %d and %d bytes", number, len(one), len(other))
		}
	}
	refused(t, "too long", func() { journal.Append(make([]byte, 16<<20)) })
}

func refused(t *testing.T, why string, do func()) {
	t.Helper()
	defer func() {
		if said := recover(); !strings.Contains(fmt.Sprint(said), why) {
			t.Errorf("%v, not %s", said, why)
		}
	}()
	do()
}

// count is the one at the byte at of the volume.
func count(t *testing.T, v oleaph.Volume, at int64) byte {
	t.Helper()
	var held [1]byte
	if n, err := v.ReadAt(held[:], at); n != 1 || err != nil && err != io.EOF {
		t.Error(n, err)
	}
	return held[0]
}

func formatsOf() (formats []byte) {
	for _, kept := range host.Here.Dump() {
		format := byte(1)
		if len(kept.Value) > 0 && kept.Value[0] == 0xc1 {
			format = kept.Value[1]
		}
		formats = append(formats, format)
	}
	return formats
}

func TestAVolumeIsChangedAsItIsReadAndKeptSoOnceItIsWritten(t *testing.T) {
	const page = oleaph.PageSize
	before := func(v oleaph.Volume, pages int) {
		oleaphtest.Before(8, func() {
			v.Grow(pages)
			v.WriteAt([]byte{1}, 0)
			v.WriteAt([]byte{3}, int64(pages-1)*page)
		})
	}
	oleaphtest.Empty(t)
	changes = 0
	one := counts.Of(1)
	before(one, 3)
	if count(t, one, 0) != 1 || count(t, one, 4*page) != 3 || one.Pages() != 6 || changes != 1 {
		t.Errorf("it is changed %d times", changes)
	}
	if got := formatsOf(); !bytes.Equal(got, []byte{1, 1, 1}) {
		t.Errorf("who only reads writes %v", got)
	}
	one.WriteAt([]byte{7}, 8)
	if got := formatsOf(); !bytes.Equal(got, []byte{8, 8, 8}) || changes != 1 {
		t.Errorf("formats %v, %d changes", got, changes)
	}
	if count(t, one, 0) != 1 || count(t, one, 8) != 7 || count(t, one, 4*page) != 3 {
		t.Error("it holds others")
	}

	oleaphtest.Empty(t)
	before(broken, 1)
	for range 2 {
		refused(t, "no such thing", func() { broken.ReadAt(make([]byte, 1), 0) })
	}
	oleaphtest.Empty(t)
	before(shorter, 2)
	shorter.WriteAt([]byte{5}, page+1)
	if count(t, shorter, page) != 3 || count(t, shorter, page+1) != 5 || !bytes.Equal(formatsOf(), []byte{10, 10}) {
		t.Errorf("formats %v", formatsOf())
	}

	oleaphtest.Empty(t)
	for _, plot := range []string{"a", "b"} {
		before(counts.Of(2).InPlot(plot), 2)
	}
	oleaphtest.Migrate(t)
	if got := formatsOf(); !bytes.Equal(got, bytes.Repeat([]byte{8}, 6)) {
		t.Errorf("formats %v", got)
	}
	if last := counts.Of(2).InPlot("b"); count(t, last, 2*page) != 3 {
		t.Error("it holds another")
	}
	before(counts.Of(3), 2)
	oleaphtest.Before(8, func() { counts.Of(3).Grow(4096) })
	refused(t, "16 MiB", func() { counts.Of(3).Pages() })
}
