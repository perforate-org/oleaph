package host

// Words is what the app says of whom a session key speaks for.
type Words interface {
	// GiveWord gives the word: its name.
	GiveWord(word Word) ([]byte, Ungiven)
	// WithdrawWord takes the word of that name back: whether it stood.
	WithdrawWord(name []byte) (bool, Ungiven)
}

// Word is the word that a session key speaks for a person to the apps of a space.
type Word struct {
	Audience    string
	Person, Key []byte
	// Until is in milliseconds since the Unix epoch.
	Until uint64
}

// Ungiven is why an operation on words was refused: it wrote nothing.
type Ungiven uint8

// Given, and then those of the enum in db.wit, in its order.
const (
	Given Ungiven = iota
	WordUndeclared
	WordOnlyReads
	WordMalformed
	WordUntimely
	WordWithdrawn
)

var ungiven = [...]string{
	WordUndeclared: "the call did not declare the prefix of the app's words",
	WordOnlyReads:  ReadOnly,
	WordMalformed:  "a word is for a space, as /.well-known/oleaph-place names it, and on a session key",
	WordUntimely:   "a word ends from now on, and within two days",
	WordWithdrawn:  "the app took this word back",
}

// Refuse panics with the reason, if there is one.
func (u Ungiven) Refuse() {
	if u != Given {
		Refuse(ungiven[u])
	}
}
