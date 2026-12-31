package oleaph

import (
	"fmt"
	"strings"
	"testing"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/oleaphtest"
)

func refusal(do func()) (why string) {
	defer func() {
		if refused, ok := recover().(*Refused); ok {
			why = refused.Error()
		}
	}()
	do()
	return ""
}

func TestABucketKeepsFiles(t *testing.T) {
	oleaphtest.Empty(t)
	covers := NewBucket("covers")
	if why := refusal(func() { covers.Get("a") }); !strings.Contains(why, "no such bucket") {
		t.Error(why)
	}
	if !covers.Create() || covers.Create() {
		t.Error("it does not say what is new")
	}
	put := covers.Put("a.txt", Upload{Body: []byte("tea"), Metadata: map[string]string{"By": "ann"}})
	if put.Size != 3 || put.ContentType != "application/octet-stream" || put.Metadata["by"] != "ann" || time.Since(put.Created) > time.Minute {
		t.Errorf("%+v", put)
	}
	if head, ok := covers.Head("a.txt"); !ok || head.ETag != put.ETag {
		t.Errorf("%+v", head)
	}
	if body, ok := covers.Get("a.txt"); !ok || string(body) != "tea" {
		t.Errorf("%q", body)
	}
	if _, ok := covers.Get("b"); ok {
		t.Error("there is what is not")
	}
	if _, ok := covers.PutNew("a.txt", Upload{}); ok {
		t.Error("it is put over another")
	}
	for i := range 2 * firstPage {
		covers.Put(fmt.Sprintf("n/%03d", i), Upload{})
	}
	n := 0
	for key := range covers.Under("n/") {
		if key != fmt.Sprintf("n/%03d", n) {
			t.Errorf("%s is %dth", key, n)
		}
		n++
	}
	if n != 2*firstPage {
		t.Errorf("%d are listed", n)
	}
	covers.Delete("a.txt")
	covers.Delete("a.txt")
	if _, ok := covers.Head("a.txt"); ok {
		t.Error("it is there still")
	}
	soon := time.Now().Add(time.Hour)
	covers.Vouch(make([]byte, 32), Voucher{Prefix: "n/", Access: ToWrite, Until: soon})
	covers.Revoke(make([]byte, 32))
	covers.Open("n/000", soon)
	covers.Close("n/000")
	for why, do := range map[string]func(){
		"32 bytes":     func() { covers.Vouch(nil, Voucher{Until: soon}) },
		"no principal": func() { covers.Vouch(make([]byte, 32), Voucher{Holder: "x", Until: soon}) },
		"16 KiB":       func() { covers.Put("a", Upload{Body: make([]byte, 16<<10+1)}) },
	} {
		if said := refusal(do); !strings.Contains(said, why) {
			t.Errorf("%q, not %q", said, why)
		}
	}
}

func TestASearchFindsWords(t *testing.T) {
	oleaphtest.Empty(t)
	notes := NewMap[string, string]("notes")
	notes.Put("a", "Green tea, hot")
	notes.Put("b", "black tea")
	notes.Put("c", "coffee")
	NewMap[string, string]("other").Put("d", "green tea")
	if hits := notes.Search("green tea", 5); len(hits) != 2 || hits[0].Key != "a" || hits[1].Text != "black tea" {
		t.Errorf("%+v", hits)
	}
	if hits := notes.Search("tea", 1); len(hits) != 1 {
		t.Errorf("%+v", hits)
	}
	byRoom := NewMap[pair, string]("byRoom")
	byRoom.Put(pair{"x", 1}, "tea")
	byRoom.Put(pair{"y", 1}, "tea")
	if hits := byRoom.SearchUnder("y", "tea", 9); len(hits) != 1 || hits[0].Key.Room != "y" {
		t.Errorf("%+v", hits)
	}
	if why := refusal(func() { host.Here.Begin(host.Writes, host.Caller{}); defer host.Here.End(); notes.Search("tea", 1) }); why == "" {
		t.Error("a call that writes searches")
	}
}

type pair struct {
	Room string
	N    int
}
