package host

import (
	"crypto/sha256"
	"fmt"
	"regexp"
	"time"
)

// said is a word the app gave.
type said struct {
	until     uint64
	withdrawn bool
}

// longestWord is how long a word lasts at most.
const longestWord = 48 * time.Hour

var audienceName = regexp.MustCompile(`^[0-9]+(\+([0-9a-f]{2})+)?$`)

func (m *Memory) GiveWord(word Word) ([]byte, Ungiven) {
	now := m.Now()
	switch {
	case m.onlyReads():
		return nil, WordOnlyReads
	case !audienceName.MatchString(word.Audience) || len(word.Key) == 0:
		return nil, WordMalformed
	case word.Until <= now || word.Until > now+uint64(longestWord.Milliseconds()):
		return nil, WordUntimely
	}
	name := sha256.Sum256(fmt.Appendf(nil, "%s %x %x %d", word.Audience, word.Person, word.Key, word.Until))
	if m.words[name].withdrawn {
		return nil, WordWithdrawn
	}
	m.say(name, said{until: word.Until})
	return name[:], Given
}

func (m *Memory) WithdrawWord(name []byte) (bool, Ungiven) {
	if len(name) != sha256.Size {
		return false, WordMalformed
	}
	if m.onlyReads() {
		return false, WordOnlyReads
	}
	id := [sha256.Size]byte(name)
	given := m.words[id]
	if given.withdrawn || given.until <= m.Now() {
		return false, Given
	}
	m.say(id, said{given.until, true})
	return true, Given
}

// say has the word of that name be as now says, until the call fails.
func (m *Memory) say(name [sha256.Size]byte, now said) {
	before, known := m.words[name]
	if m.words == nil {
		m.words = map[[sha256.Size]byte]said{}
	}
	m.words[name] = now
	m.undone(func() {
		if known {
			m.words[name] = before
		} else {
			delete(m.words, name)
		}
	})
}
