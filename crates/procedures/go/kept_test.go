package oleaph

import (
	"bytes"
	"encoding/hex"
	"fmt"
	"io"
	"iter"
	"math/rand/v2"
	"reflect"
	"slices"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/oleaphtest"
)

func TestASetHoldsEachOnce(t *testing.T) {
	oleaphtest.Empty(t)
	likes := NewSet[string]("likes")
	post := likes.Of("post")
	if !post.Add("bob") || post.Add("bob") || !post.Add("ann") || !post.Has("ann") || likes.Has("ann") {
		t.Error("it does not say what is new")
	}
	if held := host.Here.Dump()[0].Value; len(held) != 0 {
		t.Errorf("%x is kept of an item", held)
	}
	post.Add("cat")
	for want, got := range map[string]iter.Seq[string]{
		"[ann bob cat]": post.All(),
		"[cat bob ann]": post.Backward(),
		"[bob cat]":     post.From("b"),
		"[bob ann]":     post.Before("cat"),
	} {
		if got := fmt.Sprint(slices.Collect(got)); got != want {
			t.Errorf("%s, not %s", got, want)
		}
	}
	if !post.Delete("ann") || post.Delete("ann") || post.Clear() != 2 || len(host.Here.Dump()) != 0 {
		t.Error("it does not say what was there")
	}
}

func TestACellHoldsOneValue(t *testing.T) {
	oleaphtest.Empty(t)
	settings := NewCell[article]("settings")
	if _, ok := settings.Get(); ok || settings.Delete() {
		t.Error("it holds one at first")
	}
	settings.Set(article{Title: "a"})
	settings.Of(1).Set(article{Title: "b"})
	if one, ok := settings.Get(); !ok || one.Title != "a" {
		t.Error(one)
	}
	views := NewCounter("views")
	views.Of("a").Add(3)
	if sum := views.Of("a").Add(-1); sum != 2 || views.Of("a").Get() != 2 || views.Get() != 0 {
		t.Error(sum)
	}
	views.Of("a").Reset()
	if at := views.Of("a").Get(); at != 0 {
		t.Error(at)
	}
	if !settings.Delete() || !settings.Of(1).Delete() || len(host.Here.Dump()) != 0 {
		t.Error("something is left")
	}
}

func TestATakeIsLetThroughAgainOnceItIsOldEnough(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		oleaphtest.Empty(t)
		limit := NewLimit("l", 3, 100*time.Millisecond)
		took := func(n int, want Taken) {
			t.Helper()
			if got := limit.TakeN(n); got != want {
				t.Errorf("%+v, not %+v", got, want)
			}
		}
		took(1, Taken{OK: true, Left: 2})
		time.Sleep(30 * time.Millisecond)
		took(2, Taken{OK: true})
		took(1, Taken{RetryAfter: 70 * time.Millisecond})
		took(2, Taken{RetryAfter: 100 * time.Millisecond})
		if !limit.Of("ann").Take().OK {
			t.Error("one key counts for another")
		}
		time.Sleep(69 * time.Millisecond)
		took(1, Taken{RetryAfter: time.Millisecond})
		time.Sleep(time.Millisecond)
		took(2, Taken{Left: 1, RetryAfter: 30 * time.Millisecond})
		took(1, Taken{OK: true})
		limit.Clear()
		if left := limit.Left(); left != 3 {
			t.Error(left)
		}
	})
	limit := NewLimit("l", 2, time.Second)
	for name, wrong := range map[string]func(){
		"no times": func() { NewLimit("l", 0, time.Second) }, "no time": func() { NewLimit("l", 1, 0) },
		"none": func() { limit.TakeN(0) }, "too many": func() { limit.TakeN(3) },
	} {
		if refusalOf(wrong) == nil {
			t.Errorf("%s is taken", name)
		}
	}
}

// = docs/app-data.md#what-an-app-keeps
// # all lay it out in the same bytes
func TestTakesLieAsInEveryLanguage(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		oleaphtest.Empty(t)
		limit := NewLimit("l", 1000, 6401*time.Millisecond)
		const part = 101
		time.Sleep(time.Duration(part-time.Now().UnixMilli()%part) * time.Millisecond)
		start := uint64(time.Now().UnixMilli())
		limit.Take()
		time.Sleep(100 * time.Millisecond)
		limit.TakeN(299)
		time.Sleep(time.Millisecond)
		limit.TakeN(2)
		want := encoded([]take{{start + 100, 300}, {start + 101, 2}})
		if got := host.Here.Dump()[0].Value; !bytes.Equal(got, want) {
			t.Errorf("%x, not %x", got, want)
		}
	})
}

// = docs/app-data.md#what-an-app-keeps
// # all lay it out in the same bytes
func TestRecordsLieAsInEveryLanguage(t *testing.T) {
	var layout struct {
		Steps []struct {
			After  int64
			Append []int
			Pop    int
		}
		Keys []struct {
			Key         string
			Length, Sum int
			Head        string
		}
	}
	readJSON(t, "../guest/src/kept/records/layout.json", &layout)
	synctest.Test(t, func(t *testing.T) {
		oleaphtest.Empty(t)
		journal, queue := NewJournal[[]byte]("j"), NewQueue[[]byte]("q")
		// The first step tells the moment itself.
		at := time.UnixMilli(0)
		each := byte(0)
		for _, step := range layout.Steps {
			at = at.Add(time.Duration(step.After) * time.Millisecond)
			time.Sleep(time.Until(at))
			var values [][]byte
			for _, length := range step.Append {
				each++
				values = append(values, bytes.Repeat([]byte{each}, length))
			}
			journal.Append(values...)
			queue.Push(values...)
			queue.PopN(step.Pop)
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

// numbered is the numbers and values of records, to compare.
func numbered[V any](records iter.Seq2[int, V]) string {
	said := ""
	for number, value := range records {
		said += fmt.Sprintf("%d%v ", number, value)
	}
	return said
}

func TestAJournalNumbersWhatItIsGiven(t *testing.T) {
	oleaphtest.Empty(t)
	said := NewJournal[string]("j")
	if first := []int{said.Append("a"), said.Append("b", "", "d"), said.Append()}; !reflect.DeepEqual(first, []int{0, 1, 4}) {
		t.Error(first)
	}
	if value, ok := said.Get(2); value != "" || !ok {
		t.Errorf("%q, %v", value, ok)
	}
	for _, none := range []int{-1, 4} {
		if value, ok := said.Get(none); ok {
			t.Errorf("%d is %q", none, value)
		}
	}
	check := func(got iter.Seq2[int, string], want string) {
		t.Helper()
		if got := numbered(got); got != want {
			t.Errorf("%q, not %q", got, want)
		}
	}
	check(said.All(), "0a 1b 2 3d ")
	check(said.Last(2), "2 3d ")
	check(said.Last(0), "")
	check(said.Last(9), "0a 1b 2 3d ")
	check(said.From(3), "3d ")
	check(said.Before(3), "2 1b 0a ")
	check(said.Before(99), "3d 2 1b 0a ")
	check(said.Of("r").All(), "")
	said.Clear()
	check(said.All(), "")
	if number := said.Append("e"); number != 4 {
		t.Error(number)
	}
	check(said.Before(9), "4e ")
	said.Delete()
	if left := len(host.Here.Dump()); left != 0 || said.Append("f") != 0 {
		t.Errorf("%d are left", left)
	}
}

func TestARecordIsFoundByItsNumberWhereverItLies(t *testing.T) {
	oleaphtest.Empty(t)
	journal := NewJournal[[]byte]("j")
	values := make([][]byte, 3000)
	for i := range values {
		length := i % 7
		if i%1000 >= 500 && i%1000 < 510 {
			length = 9000
		}
		values[i] = bytes.Repeat([]byte{byte(i)}, length)
	}
	for some := range slices.Chunk(values, 700) {
		journal.Append(some...)
	}
	for number, want := range values {
		if got, ok := journal.Get(number); !ok || !bytes.Equal(got, want) {
			t.Fatalf("%d is %d bytes, %v", number, len(got), ok)
		}
	}
	next := len(values)
	for number, got := range journal.Before(next) {
		if next--; number != next || !bytes.Equal(got, values[number]) {
			t.Fatalf("%d, not %d", number, next)
		}
	}
	if next != 0 {
		t.Errorf("ends at %d", next)
	}
}

func TestAJournalKeepsAsManyAsItIsTold(t *testing.T) {
	oleaphtest.Empty(t)
	short := NewJournal[[]byte]("j", MaxLength(50))
	for range 100 {
		short.Append(slices.Repeat([][]byte{make([]byte, 100)}, 20)...)
	}
	next := 1950
	for number := range short.All() {
		if number != next {
			t.Fatalf("%d, not %d", number, next)
		}
		next++
	}
	if next != 2000 {
		t.Errorf("ends at %d", next)
	}
	if _, ok := short.Get(1949); ok || len(host.Here.Dump()) > 4 {
		t.Error("it keeps more")
	}
	for number := range short.Before(1951) {
		if number != 1950 {
			t.Errorf("%d is read", number)
		}
	}
}

func TestAJournalKeepsEachAsLongAsItIsTold(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		oleaphtest.Empty(t)
		aged := NewJournal[int]("j", MaxAge(100*time.Millisecond))
		check := func(after time.Duration, want string) {
			t.Helper()
			time.Sleep(after * time.Millisecond)
			if got := numbered(aged.All()); got != want {
				t.Errorf("%q, not %q", got, want)
			}
		}
		aged.Append(5)
		time.Sleep(60 * time.Millisecond)
		aged.Append(6)
		check(39, "05 16 ")
		check(1, "16 ")
		check(60, "")
		if number := aged.Append(7); number != 2 {
			t.Error(number)
		}
		check(0, "27 ")
	})
}

func TestAQueueGivesBackInOrder(t *testing.T) {
	oleaphtest.Empty(t)
	queue := NewQueue[[]byte]("q")
	if _, ok := queue.Pop(); ok || len(host.Here.Dump()) != 0 {
		t.Error("it holds one at first")
	}
	lengths := []int{0, 7, 59, 3999, 8500, 12}
	var model [][]byte
	for step := range 300 {
		var values [][]byte
		for i := range step * 7 % 23 {
			values = append(values, bytes.Repeat([]byte{byte(step)}, lengths[(step+i)%len(lengths)]))
		}
		queue.Push(values...)
		model = append(model, values...)
		n := min(step*5%29, len(model))
		if got := queue.PopN(step * 5 % 29); !slices.EqualFunc(got, model[:n], bytes.Equal) {
			t.Fatalf("step %d takes others", step)
		}
		model = model[n:]
		if queue.Len() != len(model) {
			t.Fatalf("%d, not %d", queue.Len(), len(model))
		}
		if front, ok := queue.Peek(); ok != (len(model) > 0) || ok && !bytes.Equal(front, model[0]) {
			t.Fatalf("step %d has another at the front", step)
		}
	}
	queue.Push([]byte{1})
	queue.Clear()
	if left := len(host.Here.Dump()); left != 0 {
		t.Errorf("%d are left", left)
	}
	if refusalOf(func() { queue.PopN(-1) }) == nil {
		t.Error("less than none are taken")
	}
}

func TestAVolumeIsReadAsItIsWritten(t *testing.T) {
	oleaphtest.Empty(t)
	volume := NewVolume("v")
	if volume.Pages() != 0 || volume.Grow(3) != 0 || volume.Grow(2) != 3 || volume.Size() != 5*PageSize {
		t.Error("it does not grow")
	}
	model := make([]byte, volume.Size())
	draw := rand.New(rand.NewPCG(1, 2))
	for range 300 {
		at := draw.IntN(len(model))
		written := make([]byte, draw.IntN(min(len(model)-at, 3*PageSize))+1)
		if draw.IntN(3) > 0 {
			for i := range written {
				written[i] = byte(draw.Uint32())
			}
		}
		if n, err := volume.WriteAt(written, int64(at)); n != len(written) || err != nil {
			t.Fatal(n, err)
		}
		copy(model[at:], written)
		from := draw.IntN(len(model))
		read := bytes.Repeat([]byte{7}, draw.IntN(len(model)-from))
		if n, err := volume.ReadAt(read, int64(from)); n != len(read) || err != nil || !bytes.Equal(read, model[from:from+n]) {
			t.Fatalf("%d from %d: %v", len(read), from, err)
		}
	}
	all, err := io.ReadAll(io.NewSectionReader(volume, 0, 1<<40))
	if err != nil || !bytes.Equal(all, model) {
		t.Errorf("read whole: %d, %v", len(all), err)
	}
	volume.DropBefore(2)
	if _, ok := refusalOf(func() { volume.ReadAt(make([]byte, 1), 2*PageSize-1) }).(*Refused); !ok {
		t.Error("what was dropped is read")
	}
	for _, at := range []int64{0, volume.Size()} {
		if _, ok := refusalOf(func() { volume.WriteAt([]byte{1}, at) }).(*Refused); !ok {
			t.Errorf("written at %d", at)
		}
	}
	read := make([]byte, 5)
	if n, err := volume.ReadAt(read, volume.Size()-3); n != 3 || err != io.EOF {
		t.Error(n, err)
	}
	if volume.WriteAt(make([]byte, 3*PageSize), 2*PageSize); len(host.Here.Dump()) != 1 {
		t.Error("pages of zeros are kept")
	}
}

func TestALayoutOfALaterVersionIsNotReadAsIfItWereThisOne(t *testing.T) {
	oleaphtest.Empty(t)
	v := NewVolume("v")
	v.Grow(1)
	kept := host.Here.Dump()[0]
	kept.Value[0]++
	oleaphtest.Empty(t)
	host.DB.Put(kept.Key, kept.Value, host.Lasts)
	for name, does := range map[string]func(){"read": func() { v.Pages() }, "grown": func() { v.Grow(1) }} {
		if why := fmt.Sprint(refusalOf(does)); !strings.Contains(why, "layout 2") {
			t.Errorf("it is %s: %s", name, why)
		}
	}
}

func TestACallThatFailsLeavesPagesAsTheyWere(t *testing.T) {
	oleaphtest.Empty(t)
	journal := NewJournal[int]("j")
	journal.Append(1)
	answer := oleaphtest.Handler(failing(func() { journal.Append(2) }))
	answer.ServeHTTP(recorder(), request("POST"))
	if got := numbered(journal.All()); got != "01 " {
		t.Error(got)
	}
}
