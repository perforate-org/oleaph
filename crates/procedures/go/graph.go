package oleaph

import (
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/query"
)

// Params is the parameters of a query in GQL: $name is the value of name.
type Params map[string]any

// GQL is what the graph of the space answers to the query, in GQL (ISO/IEC 39075), each row as a T:
//
//	type Person struct {
//		Name string
//		Age  *int // NULL is nil
//	}
//
//	people, err := oleaph.GQL[Person](
//		"MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name, p.age AS age",
//		oleaph.Params{"age": 30},
//	)
//
// A struct has a field for each column that it takes, by the name that encoding/json gives it, whatever
// the case and the underscores: a field that has no column is an error, and a column that has no field is
// left out. A T may also be the type of the only column, as in GQL[string], or a map of the columns, as
// in GQL[map[string]any]. See [Decimal], [Date] and the types beside it for what Go has none of, and
// [Node], [Edge] and [Path] for what a query returns whole.
//
// In a call that may write, the query may change the graph too: later queries see that, and it applies
// with the call's other writes. The space grants the app its graph: "read-graph" or "write-graph".
//
// Give what comes from outside as a parameter, never as a part of the query. Whether a query has an answer
// is a matter of the data and of what is granted, so this returns an error, unlike the reads of maps: a
// [*GraphError]. The graph is then as it was, and the call goes on.
func GQL[T any](asked string, parameters ...Params) ([]T, error) {
	return askGQL[T](host.App, asked, parameters)
}

// SQL is what the graph answers to the query in SQL, whose parameters $1, $2, … are args in order, each
// row as [GQL] reads it:
//
//	names, err := oleaph.SQL[string]("SELECT name FROM person WHERE age > $1", 30)
//
// Each label is a table: one of nodes has their properties as its columns, and one of edges has id, src
// and dst too.
func SQL[T any](asked string, args ...any) ([]T, error) { return askSQL[T](host.App, asked, args) }

// ExecGQL is [GQL] for a query whose answer does not matter.
func ExecGQL(asked string, parameters ...Params) error {
	_, err := GQL[map[string]any](asked, parameters...)
	return err
}

// ExecSQL is [SQL] for a query whose answer does not matter.
func ExecSQL(asked string, args ...any) error {
	_, err := SQL[map[string]any](asked, args...)
	return err
}

// View is the graph as someone may see it: [ForCaller].
type View struct{ eyes host.Eyes }

// ForCaller asks the graph as whoever made the call may see it, by what GRANT gave them, where [GQL] and
// [SQL] see all that the space grants the app:
//
//	posts, err := oleaph.ForCaller.GQL[Post]("MATCH (p:Post) RETURN p.title AS title")
//
// It is answered as if there were nothing else: what is hidden is in no count and on no path. One who
// proved nothing sees what is granted to PUBLIC. What the caller may not change is [ErrRejected]. Where
// the space never granted anything, all of the graph is seen, and none of it changed.
var ForCaller = View{host.AsCaller}

// GQL is [GQL] for the view.
func (v View) GQL[T any](asked string, parameters ...Params) ([]T, error) {
	return askGQL[T](v.eyes, asked, parameters)
}

// SQL is [SQL] for the view.
func (v View) SQL[T any](asked string, args ...any) ([]T, error) {
	return askSQL[T](v.eyes, asked, args)
}

func askGQL[T any](eyes host.Eyes, asked string, parameters []Params) ([]T, error) {
	all := map[string]any{}
	for _, some := range parameters {
		for name, value := range some {
			all[name] = value
		}
	}
	frame, err := query.GQL(asked, all)
	return answerTo[T](eyes, frame, err)
}

func askSQL[T any](eyes host.Eyes, asked string, args []any) ([]T, error) {
	frame, err := query.SQL(asked, args)
	return answerTo[T](eyes, frame, err)
}

// asksGraph is in the program of an app that asks the graph, and in no other: oleaph-go finds it there,
// and has the app carry the engine that answers.
var asksGraph = "oleaph: this app asks the graph"

func answerTo[T any](eyes host.Eyes, frame []byte, err error) ([]T, error) {
	if err != nil {
		return nil, &GraphError{Code: ErrInvalidArgument, Message: err.Error()}
	}
	answer, err := host.DB.Ask(append(frame, asksGraph[len(asksGraph):]...), eyes)
	if err != nil {
		return nil, err
	}
	return query.Rows[T](answer)
}

// GraphError is why a query has no answer. [errors.Is] finds its code: ErrAlreadyExists, say.
type GraphError = host.GraphError

// GraphCode is what kind of failure left a query without an answer.
type GraphCode = host.GraphCode

const (
	// ErrInvalidArgument is a query that is not valid or not supported, or a parameter that is none.
	ErrInvalidArgument = host.InvalidArgument
	// ErrAlreadyExists is a value that only one may have, and another node or edge has.
	ErrAlreadyExists = host.AlreadyExists
	// ErrNodeNotFound is a node that is not there.
	ErrNodeNotFound = host.NodeNotFound
	// ErrTypeMismatch is a value of another type than the graph keeps there.
	ErrTypeMismatch = host.TypeMismatch
	// ErrConstraintViolation is a change that does not keep to what is declared of the graph.
	ErrConstraintViolation = host.ConstraintViolation
	// ErrLimitExceeded is a graph, or a part of it, that holds no more.
	ErrLimitExceeded = host.LimitExceeded
	// ErrQueryFailed is a query that failed over the values it found, or came to too much.
	ErrQueryFailed = host.QueryFailed
	// ErrRejected is what the app, or the caller, may not, or not in a call that only reads.
	ErrRejected = host.Rejected
	// ErrInternal is a graph that is not as it should be.
	ErrInternal = host.Internal
)

// The types of the graph that Go has none of. An integer is any of Go's, or a [big.Int]; a DATETIME or a
// ZONED DATETIME a [time.Time]; a DURATION a [time.Duration], unless it counts months; an INET a
// [netip.Addr] or a [netip.Prefix]; a CIDR a [netip.Prefix]; a list a slice, and a record a struct or a
// map. A [json.RawMessage] is a JSON document, and so is a [JSON].
type (
	// Decimal is an exact decimal number of up to 38 digits, as "12.50".
	Decimal = query.Decimal
	// UUID is a universally unique identifier. Any other [16]byte is taken as one too.
	UUID = query.UUID
	// Date is a DATE: a day, wherever it is.
	Date = query.Date
	// TimeOfDay is a LOCAL TIME: what a clock shows, wherever it is.
	TimeOfDay = query.TimeOfDay
	// LocalDateTime is a LOCAL DATETIME.
	LocalDateTime = query.LocalDateTime
	// ZonedTime is a TIME, or a ZONED TIME: what a clock shows at an offset from UTC.
	ZonedTime = query.ZonedTime
	// ZonedDateTime is a ZONED DATETIME as a parameter: a [time.Time] alone is a DATETIME, which keeps no
	// offset.
	ZonedDateTime = query.ZonedDateTime
	// Interval is a DURATION that counts months.
	Interval = query.Interval
	// JSON is a JSON document as a parameter, which encoding/json makes of what it is of.
	JSON = query.JSON

	// Node is a node that a query returns, NodeID which one it is, as ELEMENT_ID has it.
	Node = query.Node
	// NodeID is a node of the graph.
	NodeID = query.NodeID
	// Edge is an edge that a query returns.
	Edge = query.Edge
	// Path is a path that a query returns.
	Path = query.Path
)

// ParseUUID is the UUID that text writes, as a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11.
func ParseUUID(text string) (UUID, error) { return query.ParseUUID(text) }
