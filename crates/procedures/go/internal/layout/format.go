package layout

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"math"
	"strconv"
)

// marked is what a value begins with that says which format it is in: no text has this byte.
const marked = 0xc1

// FirstFormat is the format from before every change. Every other goes by the number of the change that
// made it.
const FirstFormat = 1

var errMark = errors.New("not the mark of a format")

// Mark is value, which is in the format, as a key of the app's area holds it. One of the first format
// says so only if it would seem to say another.
func Mark(format uint32, value []byte) []byte {
	if format == FirstFormat && (len(value) == 0 || value[0] != marked) {
		return value
	}
	return append(binary.AppendUvarint([]byte{marked}, uint64(format)), value...)
}

// Unmark is the format of a value that a key of the app's area holds, and the value.
func Unmark(kept []byte) (format uint32, value []byte, err error) {
	if len(kept) == 0 || kept[0] != marked {
		return FirstFormat, kept, nil
	}
	told, n := binary.Uvarint(kept[1:])
	if n <= 0 || n > binary.MaxVarintLen32 || kept[n] == 0 || told > math.MaxUint32 {
		return 0, nil, errMark
	}
	return uint32(told), kept[1+n:], nil
}

// Step says what a step of the path of a scope is.
type Step byte

// The steps, by the byte that each begins with.
const (
	StepName Step = iota + 1
	StepText
	StepInteger
	StepBytes
	StepKind
)

// What the first byte of a key in a scope is, and of one in a plot: no name begins with either.
const (
	InScope = 0xfe
	InPlot  = 0xff
)

// Structure says what the keys of a scope are of.
type Structure byte

// The structures, by the byte that follows the path of the scope.
const (
	AMap Structure = iota + 0x10
	ASet
	ACell
	AVolume
	AJournal
	AQueue
	ALimit
)

// Located is where a key of the app's area lies.
type Located struct {
	// Plot is the plot as its key lies, or nil if it lies in none.
	Plot []byte
	// Parts is what its scope is split by, in order: each a string, an int64, a uint64 if it is too large
	// for that, or a []byte.
	Parts []any
	// Key is the same key in no plot, and in a scope that nothing splits.
	Key []byte
}

// Locate says where key lies.
func Locate(key []byte) (Located, error) {
	at := Located{Key: key}
	if len(key) > 0 && key[0] == InPlot {
		plot, rest, ok := takeDelimited(key[1:])
		if !ok {
			return at, errScope(key)
		}
		at.Plot, at.Key = plot, rest
	}
	if len(at.Key) == 0 || at.Key[0] != InScope {
		return at, nil
	}
	rest, unsplit := at.Key[1:], []byte{InScope}
	for len(rest) > 0 {
		tag := rest[0]
		if of := Structure(tag); of >= AMap && of <= ALimit {
			at.Key = append(unsplit, rest...)
			return at, nil
		}
		part, after, ok := takeDelimited(rest[1:])
		if !ok {
			break
		}
		switch Step(tag) {
		case StepName, StepKind:
			unsplit = PutDelimited(append(unsplit, tag), part)
		case StepText:
			at.Parts = append(at.Parts, string(part))
		case StepBytes:
			at.Parts = append(at.Parts, part)
		case StepInteger:
			at.Parts = append(at.Parts, integer(string(part)))
		default:
			return at, errScope(key)
		}
		rest = after
	}
	return at, errScope(key)
}

// PathIn is where what has the name in no plot and split by nothing lies that key is of: nil if it is of
// nothing such.
func PathIn(key, name []byte) []byte {
	rest := key
	if len(rest) > 0 && rest[0] == InPlot {
		_, rest, _ = takeDelimited(rest[1:])
	}
	if len(rest) == 0 {
		return nil
	}
	unsplit, rest := []byte{rest[0]}, rest[1:]
	for !bytes.Equal(unsplit, name) {
		if len(rest) == 0 {
			return nil
		}
		tag := rest[0]
		part, after, ok := takeDelimited(rest[1:])
		if !ok {
			return nil
		}
		if Step(tag) == StepName || Step(tag) == StepKind {
			unsplit = PutDelimited(append(unsplit, tag), part)
		}
		rest = after
	}
	return key[:len(key)-len(rest)]
}

func integer(written string) any {
	if n, err := strconv.ParseInt(written, 10, 64); err == nil {
		return n
	}
	n, _ := strconv.ParseUint(written, 10, 64)
	return n
}

func errScope(key []byte) error { return fmt.Errorf("the key %q is of no scope", key) }
