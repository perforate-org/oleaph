package oleaph

import (
	"strings"
	"testing"
	"time"

	"github.com/perforate-org/oleaph-go/oleaphtest"
)

func TestAWordIsGivenOnceAndTakenBackForGood(t *testing.T) {
	oleaphtest.Empty(t)
	word := Word{Audience: "7", Person: [32]byte{1}, Key: []byte("key"), Until: time.Now().Add(time.Hour)}
	id := word.Give()
	if word.Give() != id {
		t.Error("the same word has two ids")
	}
	other := word
	other.Person = [32]byte{2}
	if other.Give() == id {
		t.Error("two words have one id")
	}
	if !id.Withdraw() || id.Withdraw() {
		t.Error("it does not say what stood")
	}
	if (WordID{}).Withdraw() {
		t.Error("a word never given stood")
	}
	if why := refusal(func() { word.Give() }); !strings.Contains(why, "took this word back") {
		t.Error(why)
	}
}

func TestAWordNoSpaceWouldTakeIsRefused(t *testing.T) {
	oleaphtest.Empty(t)
	whole := Word{Audience: "1+2a01", Key: []byte("key"), Until: time.Now().Add(time.Hour)}
	whole.Give()
	for why, spoil := range map[string]func(*Word){
		"is for a space":   func(w *Word) { w.Audience = "shop" },
		"on a session key": func(w *Word) { w.Key = nil },
		"ends from now on": func(w *Word) { w.Until = time.Time{} },
		"within two days":  func(w *Word) { w.Until = time.Now().Add(49 * time.Hour) },
	} {
		word := whole
		spoil(&word)
		if said := refusal(func() { word.Give() }); !strings.Contains(said, why) {
			t.Errorf("%s: %s", why, said)
		}
	}
}
