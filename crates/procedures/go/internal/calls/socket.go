//go:build !wasip1

package calls

import (
	"bufio"
	"bytes"
	"crypto/rand"
	"crypto/sha1"
	"encoding/base64"
	"encoding/binary"
	jsonv2 "encoding/json/v2"
	"errors"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"unicode/utf8"

	"github.com/perforate-org/oleaph-go/internal/events"
	"github.com/perforate-org/oleaph-go/internal/host"
)

func isUpgrade(r *http.Request) bool {
	return r.Method == http.MethodGet && strings.EqualFold(r.Header.Get("Upgrade"), "websocket")
}

// listening is the connections that listen on each channel.
type listening struct {
	mu sync.Mutex
	on map[string]map[*connection]struct{}
}

func (l *listening) set(channel string, c *connection) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.on == nil {
		l.on = map[string]map[*connection]struct{}{}
	}
	if l.on[channel] == nil {
		l.on[channel] = map[*connection]struct{}{}
	}
	l.on[channel][c] = struct{}{}
}

func (l *listening) unset(channel string, c *connection) {
	l.mu.Lock()
	defer l.mu.Unlock()
	delete(l.on[channel], c)
}

func (l *listening) leave(c *connection) {
	l.mu.Lock()
	defer l.mu.Unlock()
	for _, all := range l.on {
		delete(all, c)
	}
}

func (l *listening) publish(message host.Published) {
	l.mu.Lock()
	defer l.mu.Unlock()
	kind := byte(opText)
	if message.Kind == host.Binary {
		kind = opBinary
	}
	for c := range l.on[message.Channel] {
		c.write(kind, message.Content)
	}
}

// connection is a WebSocket of a client.
type connection struct {
	id   string
	from *http.Request
	mu   sync.Mutex
	conn net.Conn
}

// open opens the WebSocket that r asks for, if the app does, and tells the app what happens on it.
func (n *node) open(w http.ResponseWriter, r *http.Request) {
	c := &connection{id: rand.Text(), from: r}
	answer := n.happened(c, events.Event{Type: events.Open})
	said, err := events.Decode(answer.Body.Bytes())
	if answer.Code != http.StatusOK || err != nil || len(said) == 0 || said[0].Type != events.Open {
		w.WriteHeader(answer.Code)
		_, _ = answer.Body.WriteTo(w)
		return
	}
	hijacker, can := w.(http.Hijacker)
	if !can {
		http.Error(w, "no WebSocket over this", http.StatusHTTPVersionNotSupported)
		return
	}
	conn, buffered, err := hijacker.Hijack()
	if err != nil {
		log.Print(err)
		return
	}
	defer conn.Close()
	defer n.sockets.leave(c)
	c.conn = conn
	// RFC 6455, 4.2.2.
	accepted := sha1.Sum([]byte(r.Header.Get("Sec-WebSocket-Key") + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
	_, _ = io.WriteString(conn, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"+
		"Sec-WebSocket-Accept: "+base64.StdEncoding.EncodeToString(accepted[:])+"\r\n\r\n")
	n.obey(c, said[1:])
	for {
		e, err := c.next(buffered.Reader)
		if err != nil {
			n.happened(c, events.Event{Type: events.Disconnect})
			return
		}
		answer := n.happened(c, e)
		said, err := events.Decode(answer.Body.Bytes())
		if answer.Code != http.StatusOK || err != nil {
			said = []events.Event{events.Closing(1011, "")}
		}
		if n.obey(c, said) == ended || e.Type == events.Close {
			return
		}
	}
}

// happened tells the app of e.
func (n *node) happened(c *connection, e events.Event) *httptest.ResponseRecorder {
	r := c.from.Clone(c.from.Context())
	r.Method = http.MethodPost
	r.Header.Set("Content-Type", events.MediaType)
	r.Header.Set(events.ConnectionID, c.id)
	body := events.Encode([]events.Event{e})
	r.Body, r.ContentLength = io.NopCloser(bytes.NewReader(body)), int64(len(body))
	answer := httptest.NewRecorder()
	n.app.ServeHTTP(answer, r)
	return answer
}

// after is what becomes of a connection.
type after int

const (
	goesOn after = iota
	ended
)

// obey does what the app says.
func (n *node) obey(c *connection, said []events.Event) after {
	for _, e := range said {
		switch e.Type {
		case events.Binary:
			c.write(opBinary, e.Content)
		case events.Close:
			c.write(opClose, e.Content)
			return ended
		case events.Text:
			if message, is := bytes.CutPrefix(e.Content, []byte(events.ToClient)); is {
				c.write(opText, message)
			} else if control, is := bytes.CutPrefix(e.Content, []byte(events.ToNode)); is {
				n.control(c, control)
			}
		}
	}
	return goesOn
}

func (n *node) control(c *connection, said []byte) {
	var control events.Control
	if jsonv2.Unmarshal(said, &control) != nil {
		return
	}
	switch control.Type {
	case events.Subscribe:
		n.sockets.set(control.Channel, c)
	case events.Unsubscribe:
		n.sockets.unset(control.Channel, c)
	}
}

// The operations of frames, RFC 6455, 5.2.
const (
	opMore   = 0
	opText   = 1
	opBinary = 2
	opClose  = 8
	opPing   = 9
	opPong   = 10

	last = 0x80
	mask = 0x80
)

// What the length of a frame is written as, if it does not fit beside the mask.
const (
	in16 = 126
	in64 = 127
)

func (c *connection) write(op byte, content []byte) {
	head := []byte{last | op}
	switch n := len(content); {
	case n < in16:
		head = append(head, byte(n))
	case n <= 0xffff:
		head = binary.BigEndian.AppendUint16(append(head, in16), uint16(n))
	default:
		head = binary.BigEndian.AppendUint64(append(head, in64), uint64(n))
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	// Whether it arrived shows when the next frame is read.
	_, _ = c.conn.Write(append(head, content...))
}

// mostMessage is the most bytes of a message of a client.
const mostMessage = 1 << 20

var errFrame = errors.New("a frame that no client sends")

// next is what the client says next. It answers pings, which may come amid a message.
func (c *connection) next(from *bufio.Reader) (events.Event, error) {
	var whole events.Event
	for {
		op, end, content, err := frame(from)
		if err != nil {
			return events.Event{}, err
		}
		switch op {
		case opPing:
			c.write(opPong, content)
			continue
		case opClose:
			return events.Event{Type: events.Close, Content: content}, nil
		case opPong:
			continue
		case opText:
			whole.Type = events.Text
		case opBinary:
			whole.Type = events.Binary
		}
		whole.Content = append(whole.Content, content...)
		if whole.Type == "" || len(whole.Content) > mostMessage {
			return events.Event{}, errFrame
		}
		if end {
			if whole.Type == events.Text && !utf8.Valid(whole.Content) {
				return events.Event{}, errFrame
			}
			return whole, nil
		}
	}
}

// frame reads one, and says whether a message ends with it.
func frame(from *bufio.Reader) (op byte, end bool, content []byte, err error) {
	var head [2]byte
	if _, err := io.ReadFull(from, head[:]); err != nil {
		return 0, false, nil, err
	}
	size := uint64(head[1] &^ mask)
	switch size {
	case in16:
		var long [2]byte
		_, err = io.ReadFull(from, long[:])
		size = uint64(binary.BigEndian.Uint16(long[:]))
	case in64:
		var long [8]byte
		_, err = io.ReadFull(from, long[:])
		size = binary.BigEndian.Uint64(long[:])
	}
	if err != nil || head[1]&mask == 0 || size > mostMessage {
		return 0, false, nil, errors.Join(err, errFrame)
	}
	var key [4]byte
	content = make([]byte, size)
	if _, err := io.ReadFull(from, key[:]); err != nil {
		return 0, false, nil, err
	}
	if _, err := io.ReadFull(from, content); err != nil {
		return 0, false, nil, err
	}
	for i := range content {
		content[i] ^= key[i%4]
	}
	return head[0] & 0xf, head[0]&last != 0, content, nil
}
