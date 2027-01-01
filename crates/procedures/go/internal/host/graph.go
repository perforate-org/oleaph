package host

// Eyes is whose view of the graph a query has.
type Eyes uint8

// The app's, of all that the space grants it, or the caller's.
const (
	App Eyes = iota
	AsCaller
)

// GraphCode is what kind of failure left a query without an answer.
type GraphCode string

// Error says which.
func (c GraphCode) Error() string { return "oleaph: " + string(c) }

// The kinds, by the names that the errors of the other languages have.
const (
	InvalidArgument     GraphCode = "invalid-argument"
	AlreadyExists       GraphCode = "already-exists"
	NodeNotFound        GraphCode = "node-not-found"
	TypeMismatch        GraphCode = "type-mismatch"
	ConstraintViolation GraphCode = "constraint-violation"
	LimitExceeded       GraphCode = "limit-exceeded"
	QueryFailed         GraphCode = "query-failed"
	Rejected            GraphCode = "rejected"
	Internal            GraphCode = "internal"
)

// graphCodes is the kinds in the order of the enum in db.wit.
var graphCodes = [...]GraphCode{InvalidArgument, AlreadyExists, NodeNotFound, TypeMismatch,
	ConstraintViolation, LimitExceeded, QueryFailed, Rejected, Internal}

// GraphError is why a query has no answer.
type GraphError struct {
	Code GraphCode
	// Message explains it to a person.
	Message string
}

// Error is its message.
func (e *GraphError) Error() string { return "oleaph: " + e.Message }

// Unwrap is its code, for [errors.Is].
func (e *GraphError) Unwrap() error { return e.Code }

// Hit is a passage of a value that a search found.
type Hit struct {
	Key     []byte
	Passage uint16
	Text    string
	Score   uint64
}

// Why a search is refused.
const (
	SearchWrites = "a call that may write does not search: search in a GET or a QUERY"
	Unindexed    = "there is no index to search: the space is not searchable, or keeps its data on nodes that do not trust each other, or the call reaches for more than one shard"
)
