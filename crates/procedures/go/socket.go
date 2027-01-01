package oleaph

import (
	jsonv2 "encoding/json/v2"
	"io"
	"mime"
	"net/http"
	"reflect"

	"github.com/perforate-org/oleaph-go/internal/events"
	"github.com/perforate-org/oleaph-go/internal/host"
)

// Said is what a message of a WebSocket is: text, or bytes.
type Said interface{ ~string | ~[]byte }

func saidOf[M Said](message M) host.Said {
	kind := host.Binary
	if reflect.TypeFor[M]().Kind() == reflect.String {
		kind = host.Text
	}
	return host.Said{Kind: kind, Content: []byte(message)}
}

// Sockets answers what happens on WebSockets: have it handle the POST of the path that they are opened
// at.
//
//	http.Handle("POST /room", oleaph.Sockets{
//		Open: func(s *oleaph.Socket, _ *http.Request) bool {
//			s.Subscribe("room")
//			s.Send("welcome")
//			return true
//		},
//		Text: func(_ *oleaph.Socket, message string) { oleaph.Publish("room", message) },
//	})
//
// The node keeps the connections, and the app runs only while something happens on one: each time in a
// call of its own, which may write. So keep what a connection needs in a map, by its ID. What is nil
// does nothing.
type Sockets struct {
	// Open is asked to open one, by a request with the headers that the client sent, and says whether to.
	Open func(*Socket, *http.Request) bool
	// Text and Binary are given what the client sends.
	Text   func(*Socket, string)
	Binary func(*Socket, []byte)
	// Close is told that it ended, with the code and the reason that the client gave, or with 1006 if the
	// connection dropped.
	Close func(s *Socket, code int, reason string)
}

// Socket is one WebSocket, while a call answers what happened on it.
type Socket struct {
	id  string
	say []events.Event
}

// ID is the name of the connection, the same each time. Only the node gives it, so it can be trusted.
func (s *Socket) ID() string { return s.id }

// Send sends the client message, as text if it is a string.
func (s *Socket) Send[M Said](message M) {
	said := saidOf(message)
	if said.Kind == host.Binary {
		s.say = append(s.say, events.Event{Type: events.Binary, Content: said.Content})
		return
	}
	s.text(events.ToClient, said.Content)
}

// Subscribe has the connection get what is published on channel, by [Publish].
func (s *Socket) Subscribe(channel string) { s.control(events.Subscribe, channel) }

// Unsubscribe has it get that no more.
func (s *Socket) Unsubscribe(channel string) { s.control(events.Unsubscribe, channel) }

// Close closes the connection. The code 1000 says that all is well.
func (s *Socket) Close(code int, reason string) { s.say = append(s.say, events.Closing(code, reason)) }

func (s *Socket) control(what, channel string) {
	said, err := jsonv2.Marshal(events.Control{Type: what, Channel: channel})
	if err != nil {
		host.Refuse("the name of a channel is not UTF-8")
	}
	s.text(events.ToNode, said)
}

func (s *Socket) text(to string, said []byte) {
	s.say = append(s.say, events.Event{Type: events.Text, Content: append([]byte(to), said...)})
}

func (all Sockets) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	s := &Socket{id: r.Header.Get(events.ConnectionID)}
	media, _, _ := mime.ParseMediaType(r.Header.Get("Content-Type"))
	body, err := io.ReadAll(r.Body)
	happened, malformed := events.Decode(body)
	if s.id == "" || media != events.MediaType || err != nil || malformed != nil {
		http.Error(w, "open a WebSocket here", http.StatusBadRequest)
		return
	}
	var opened []events.Event
	for _, e := range happened {
		if e.Type == events.Open {
			if all.Open != nil && !all.Open(s, r) {
				http.Error(w, "refused", http.StatusForbidden)
				return
			}
			opened = []events.Event{e}
			continue
		}
		all.heard(s, e)
	}
	w.Header().Set("Content-Type", events.MediaType)
	w.Header().Set(events.Extensions, events.Grip)
	_, _ = w.Write(events.Encode(append(opened, s.say...)))
}

func (all Sockets) heard(s *Socket, e events.Event) {
	switch e.Type {
	case events.Text:
		if all.Text != nil {
			all.Text(s, string(e.Content))
		}
	case events.Binary:
		if all.Binary != nil {
			all.Binary(s, e.Content)
		}
	case events.Close, events.Disconnect:
		code, reason := events.Dropped, ""
		if e.Type == events.Close {
			code, reason = e.Closed()
		}
		if all.Close != nil {
			all.Close(s, code, reason)
		}
		if e.Type == events.Close {
			// A close is answered with a close.
			s.say = append(s.say, e)
		}
	}
}
