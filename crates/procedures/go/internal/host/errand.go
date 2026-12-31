package host

// An Errand is what a call has done once it is over and its writes apply. One that fails has none.
type Errand interface{ errand() }

// Handling is which procedure of the app hears what an errand came to, and what it is given beside.
type Handling struct {
	Handler string
	Context []byte
}

// A Field is a header of a request.
type Field struct {
	Name  string
	Value []byte
}

// A Request is asked over HTTP.
type Request struct {
	Handling
	Method string
	URL    string
	Header []Field
	Body   []byte
	// Limit is the most bytes that the body of the answer may have.
	Limit uint32
}

// methods is those that a request may have, with the numbers of the enum in db.wit.
var methods = map[string]uint8{"GET": 0, "HEAD": 1, "POST": 2, "PUT": 3, "PATCH": 4, "DELETE": 5}

// CanAsk says whether a request may have the method.
func CanAsk(method string) bool {
	_, can := methods[method]
	return can
}

// A DaemonRequest is asked of the program of a daemon of the space.
type DaemonRequest struct {
	Daemon string
	Request
	// Within is how many milliseconds it waits for the program: as long as any does, if [Lasts].
	Within uint64
}

// A Message calls a procedure of another app of the space.
type Message struct {
	Handling
	App       string
	Procedure string
	Args      [][]byte
}

// A Timer calls its handler at a moment, in milliseconds since the Unix epoch.
type Timer struct {
	Handling
	At uint64
}

// Published is sent to every WebSocket that listens on a channel.
type Published struct {
	Channel string
	Said
}

// Said is a message of a WebSocket.
type Said struct {
	Kind    Kind
	Content []byte
}

// Kind is what a message of a WebSocket is made of.
type Kind int

// Text in UTF-8, or bytes.
const (
	Text Kind = iota
	Binary
)

func (Request) errand()       {}
func (DaemonRequest) errand() {}
func (Message) errand()       {}
func (Timer) errand()         {}
func (Published) errand()     {}
