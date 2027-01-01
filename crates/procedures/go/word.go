package oleaph

import (
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Word is an app's word that a session key speaks for a person, to the apps of one space that takes the
// app's sign-ins ("sign-ins"), until a time.
//
// An app holds no secret key with which to sign people in, as every replica of its shard runs it. It
// gives its word instead, which the space it is for finds among the app's keys, and whoever holds the
// session key signs their requests to that space's apps themselves.
//
// Each session key has one word at most: who stays signed in longer has a word on another key.
type Word struct {
	// Audience is the space it is for: what comes before the / in what GET /.well-known/oleaph-place
	// at its app's origin answers.
	Audience string
	// Person is a number the app drew at random for them and that space alone, so that no two spaces
	// can tell that someone is the same. The space's apps know them by a principal made of it.
	Person [32]byte
	// Key is the session key, as encodedKey of @oleaph/signer writes it.
	Key []byte
	// Until is when it ends, to the millisecond: two days from now at most.
	Until time.Time
}

// WordID is what an app takes a [Word] back by.
type WordID [32]byte

// Give gives the word: what to take it back by.
func (w Word) Give() WordID {
	name, ungiven := host.DB.GiveWord(host.Word{
		Audience: w.Audience, Person: w.Person[:], Key: w.Key, Until: uint64(max(w.Until.UnixMilli(), 0)),
	})
	ungiven.Refuse()
	return WordID(name)
}

// Withdraw takes the word back, which the space it is for stops taking within seconds: whether it stood
// until then.
func (id WordID) Withdraw() bool {
	stood, ungiven := host.DB.WithdrawWord(id[:])
	ungiven.Refuse()
	return stood
}
