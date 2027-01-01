package calls

import (
	"errors"
	"fmt"
	"log"
	"runtime/debug"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// A Procedure is what is called by a name, with the arguments given: what it returns, or why it failed.
type Procedure func(args [][]byte) ([]byte, error)

// Card is what the database, and who looks for a procedure to call, is told of one.
type Card struct {
	Name        string
	Description string
	Access      host.Access
	Parameters  []Parameter
	// Results is the names of what the procedure returns.
	Results []string
}

// Parameter is an argument that a procedure takes.
type Parameter struct {
	Name        string
	Description string
	Kind        Kind
	Need        Need
}

// Kind is what an argument is, with the numbers of the enum in db.wit.
type Kind uint8

// Text, an integer, a bool, or bytes.
const (
	Text Kind = iota
	Integer
	Boolean
	Bytes
)

// Need is whether a call may leave an argument out.
type Need int

// A call must give it, or may.
const (
	Required Need = iota
	Optional
)

var (
	procedures = map[string]Procedure{}
	cards      []func() Card
	first      []func()
)

// BeforeAll has check be done once the app started, before the database learns of its procedures and
// before the first call.
func BeforeAll(check func()) { first = append(first, check) }

func start() {
	for _, check := range first {
		check()
	}
	first = nil
}

// Declare has calls of name run procedure.
func Declare(name string, procedure Procedure) {
	if name == "" || procedures[name] != nil {
		panic(fmt.Sprintf("oleaph: %q is empty, or declared already", name))
	}
	procedures[name] = procedure
}

// Describe has the card be told.
func Describe(card Card) { DescribeLast(func() Card { return card }) }

// DescribeLast has the card be told that card makes once main ended.
func DescribeLast(card func() Card) { cards = append(cards, card) }

// Cards is those of all procedures that have one.
func Cards() []Card {
	start()
	told := make([]Card, len(cards))
	for i, card := range cards {
		told[i] = card()
	}
	return told
}

// OfShard has only the shard call procedure: with a timer, or what an errand came to. Anyone may name a
// procedure, so without it they could make up what a server answered. Another app of the space still can:
// its messages come from the shard too.
func OfShard(procedure Procedure) Procedure {
	return func(args [][]byte) ([]byte, error) {
		if host.DB.Caller().Kind != host.Shard {
			return nil, errors.New("only the database calls this procedure")
		}
		return procedure(args)
	}
}

// Run runs the procedure name. None of its writes may apply if it fails.
func Run(name string, args [][]byte) (said []byte, err error) {
	defer func() {
		if why := recover(); why != nil {
			log.Printf("%s: %v\n%s", name, why, debug.Stack())
			said, err = nil, errors.New("the procedure failed")
		}
	}()
	start()
	procedure := procedures[name]
	if procedure == nil {
		return nil, errors.New("no such procedure")
	}
	return procedure(args)
}
