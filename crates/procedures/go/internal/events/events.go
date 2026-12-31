// Package events is what happens on a WebSocket, as a node tells an app of it and is answered:
// WebSocket-over-HTTP, as Pushpin has it, in GRIP.
package events

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"strconv"
	"strings"
	"unicode/utf8"
)

// What a request that tells of events, and its answer, is marked with.
const (
	MediaType    = "application/websocket-events"
	ConnectionID = "Connection-Id"
	Extensions   = "Sec-WebSocket-Extensions"
	Grip         = "grip"
)

// Event is one thing that happens on a WebSocket, or is to.
type Event struct {
	Type    Type
	Content []byte
}

// Type is what an event is, by its name.
type Type string

// The events. A connection that drops without a [Close] is a [Disconnect].
const (
	Open       Type = "OPEN"
	Text       Type = "TEXT"
	Binary     Type = "BINARY"
	Ping       Type = "PING"
	Pong       Type = "PONG"
	Close      Type = "CLOSE"
	Disconnect Type = "DISCONNECT"
)

// What a text in GRIP begins with: a message to the client, or a [Control].
const (
	ToClient = "m:"
	ToNode   = "c:"
)

// Control is what the node does about a connection.
type Control struct {
	Type    string `json:"type"`
	Channel string `json:"channel"`
}

// The types of [Control].
const (
	Subscribe   = "subscribe"
	Unsubscribe = "unsubscribe"
)

const line = "\r\n"

// Encode is a body that lists events.
func Encode(events []Event) []byte {
	var body bytes.Buffer
	for _, e := range events {
		body.WriteString(string(e.Type))
		if e.Type != Open && e.Type != Disconnect && (e.Type != Close || len(e.Content) > 0) {
			fmt.Fprintf(&body, " %x%s%s", len(e.Content), line, e.Content)
		}
		body.WriteString(line)
	}
	return body.Bytes()
}

var errMalformed = errors.New("not WebSocket events")

// Decode is the events that a body lists.
func Decode(body []byte) (events []Event, err error) {
	for len(body) > 0 {
		head, rest, ok := bytes.Cut(body, []byte(line))
		if !ok {
			return nil, errMalformed
		}
		name, length, has := strings.Cut(string(head), " ")
		e := Event{Type: Type(name)}
		if has {
			size, err := strconv.ParseUint(length, 16, 31)
			if err != nil || uint64(len(rest)) < size+uint64(len(line)) || string(rest[size:size+2]) != line {
				return nil, errMalformed
			}
			e.Content, rest = rest[:size], rest[size+2:]
		}
		if !e.sound(has) {
			return nil, errMalformed
		}
		events, body = append(events, e), rest
	}
	return events, nil
}

func (e Event) sound(hasContent bool) bool {
	switch e.Type {
	case Open, Disconnect:
		return !hasContent
	case Text:
		return hasContent && utf8.Valid(e.Content)
	case Binary, Ping, Pong:
		return hasContent
	case Close:
		return true
	}
	return false
}

// The codes of a close that says none, and of a connection that dropped.
const (
	noCode  = 1005
	Dropped = 1006
)

// Closing is a [Close] with a code and a reason.
func Closing(code int, reason string) Event {
	return Event{Close, append(binary.BigEndian.AppendUint16(nil, uint16(code)), reason...)}
}

// Closed is the code and the reason of a [Close].
func (e Event) Closed() (code int, reason string) {
	if len(e.Content) < 2 {
		return noCode, ""
	}
	return int(binary.BigEndian.Uint16(e.Content)), string(e.Content[2:])
}
