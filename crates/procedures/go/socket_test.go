package oleaph_test

import (
	"bufio"
	"encoding/binary"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/perforate-org/oleaph-go"
	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/events"
	"github.com/perforate-org/oleaph-go/oleaphtest"
)

type words string

var room = oleaph.Sockets{
	Open: func(s *oleaph.Socket, r *http.Request) bool {
		s.Subscribe("room")
		s.Send("welcome")
		s.Send([]byte{1, 2})
		return r.URL.Query().Get("as") != "nobody"
	},
	Text: func(s *oleaph.Socket, message string) {
		switch message {
		case "leave":
			s.Unsubscribe("room")
			s.Send(words("left"))
		case "bye":
			s.Close(1000, "bye")
		default:
			oleaph.Publish("room", message)
		}
	},
	Binary: func(_ *oleaph.Socket, message []byte) { oleaph.Publish("room", append(message, 0xff)) },
	Close: func(_ *oleaph.Socket, code int, reason string) {
		log.Append(fmt.Sprint("closed ", code, reason))
	},
}

func TestTheAppAnswersEventsInGRIP(t *testing.T) {
	oleaphtest.Empty(t)
	answered := func(target, body, id string) string {
		r := httptest.NewRequest("POST", target, strings.NewReader(body))
		r.Header.Set("Connection-Id", id)
		r.Header.Set("Content-Type", "application/websocket-events")
		w := httptest.NewRecorder()
		oleaphtest.Handler(room).ServeHTTP(w, r)
		return fmt.Sprintf("%d %s %s %q", w.Code, w.Header().Get("Content-Type"), w.Header().Get("Sec-WebSocket-Extensions"), w.Body)
	}
	const good = "200 application/websocket-events grip "
	// What the SDK for JavaScript answers, too.
	expect(t, answered("/", "OPEN\r\n", "1"),
		good+`"OPEN\r\nTEXT 27\r\nc:{\"type\":\"subscribe\",\"channel\":\"room\"}\r\nTEXT 9\r\nm:welcome\r\nBINARY 2\r\n\x01\x02\r\n"`)
	expect(t, answered("/", "TEXT 5\r\nleave\r\nPING 0\r\n\r\n", "1"),
		good+`"TEXT 29\r\nc:{\"type\":\"unsubscribe\",\"channel\":\"room\"}\r\nTEXT 6\r\nm:left\r\n"`)
	expect(t, answered("/", "CLOSE 5\r\n\x03\xe8bye\r\n", "1"), good+`"CLOSE 5\r\n\x03\xe8bye\r\n"`)
	expect(t, answered("/", "CLOSE\r\n", "1"), good+`"CLOSE\r\n"`)
	expect(t, answered("/", "DISCONNECT\r\n", "1"), good+`""`)
	expect(t, logged(), "closed 1000bye; closed 1005; closed 1006")
	refused := `403 text/plain; charset=utf-8  "refused\n"`
	expect(t, answered("/?as=nobody", "OPEN\r\n", "1"), refused)
	malformed := `400 text/plain; charset=utf-8  "open a WebSocket here\n"`
	for _, body := range []string{"OPEN", "OPEN 0\r\n\r\n", "TEXT\r\n", "TEXT 9\r\nshort\r\n", "TEXT x\r\n\r\n", "TEXT 1\r\n\xff\r\n", "TEXT 1\r\nab\r\n", "WHAT\r\n"} {
		expect(t, answered("/", body, "1"), malformed)
	}
	expect(t, answered("/", "OPEN\r\n", ""), malformed)
}

func TestEventsReadAsTheyAreWritten(t *testing.T) {
	all := []events.Event{
		{Type: events.Open}, {Type: events.Text, Content: []byte("a\r\nb")}, {Type: events.Binary, Content: []byte{}},
		{Type: events.Close}, events.Closing(1001, "x"), {Type: events.Disconnect},
	}
	read, err := events.Decode(events.Encode(all))
	if err != nil || fmt.Sprint(read) != fmt.Sprint(all) {
		t.Error(read, err)
	}
}

// client is a browser's part of a WebSocket.
type client struct {
	t    *testing.T
	conn net.Conn
	from *bufio.Reader
}

func opened(t *testing.T, url string) (c client, status string) {
	conn, err := net.Dial("tcp", strings.TrimPrefix(url, "http://"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.Close() })
	_ = conn.SetDeadline(time.Now().Add(time.Minute))
	fmt.Fprint(conn, "GET /room HTTP/1.1\r\nHost: a\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"+
		"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")
	c = client{t, conn, bufio.NewReader(conn)}
	answer, err := http.ReadResponse(c.from, nil)
	if err != nil {
		t.Fatal(err)
	}
	return c, fmt.Sprint(answer.StatusCode, " ", answer.Header.Get("Sec-WebSocket-Accept"))
}

func (c client) say(head byte, content string) {
	frame := []byte{head, 0x80 | byte(len(content))}
	if len(content) > 125 {
		frame = binary.BigEndian.AppendUint16([]byte{head, 0x80 | 126}, uint16(len(content)))
	}
	key := []byte{1, 2, 3, 4}
	frame = append(frame, key...)
	for i := range len(content) {
		frame = append(frame, content[i]^key[i%4])
	}
	_, _ = c.conn.Write(frame)
}

func (c client) hears(head byte, content string) {
	c.t.Helper()
	said := make([]byte, 2)
	_, err := io.ReadFull(c.from, said)
	size := int(said[1])
	if size == 126 {
		long := make([]byte, 2)
		_, _ = io.ReadFull(c.from, long)
		size = int(binary.BigEndian.Uint16(long))
	}
	body := make([]byte, size)
	_, _ = io.ReadFull(c.from, body)
	if err != nil || said[0] != head || string(body) != content {
		c.t.Fatalf("heard %x %.40q %v, not %x %.40q", said[0], body, err, head, content)
	}
}

func TestGoRunKeepsWebSocketsAsANodeDoes(t *testing.T) {
	oleaphtest.Empty(t)
	mux := http.NewServeMux()
	mux.Handle("POST /room", room)
	served := httptest.NewServer(calls.Developing(mux))
	defer served.Close()
	const accepted = "101 s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
	ann, status := opened(t, served.URL)
	expect(t, status, accepted)
	bob, _ := opened(t, served.URL)
	for _, c := range []client{ann, bob} {
		c.hears(0x81, "welcome")
		c.hears(0x82, "\x01\x02")
	}
	long := strings.Repeat("long", 100)
	ann.say(0x01, long[:200])
	ann.say(0x89, "ping")
	ann.hears(0x8a, "ping")
	ann.say(0x80, long[200:])
	bob.say(0x82, "\x01")
	for _, c := range []client{ann, bob} {
		heard, _ := c.from.Peek(1)
		if heard[0] == 0x81 {
			c.hears(0x81, long)
			c.hears(0x82, "\x01\xff")
		} else {
			c.hears(0x82, "\x01\xff")
			c.hears(0x81, long)
		}
	}
	ann.say(0x81, "leave")
	ann.hears(0x81, "left")
	bob.say(0x81, "bye")
	bob.hears(0x88, "\x03\xe8bye")
	ann.say(0x88, "\x03\xe9")
	ann.hears(0x88, "\x03\xe9")
}

func TestGoRunDoesWhatCallsSend(t *testing.T) {
	oleaphtest.Empty(t)
	pay := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { fmt.Fprint(w, "ok") }))
	defer pay.Close()
	served := httptest.NewServer(calls.Developing(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == "GET" {
			n := 0
			for range log.All() {
				n++
			}
			fmt.Fprint(w, n)
			return
		}
		remind.After(10*time.Millisecond, order{ID: "a"})
		request, _ := http.NewRequest("GET", pay.URL, nil)
		paid.Send(request, order{ID: "b"})
	})))
	defer served.Close()
	if _, err := http.Post(served.URL, "", nil); err != nil {
		t.Fatal(err)
	}
	for deadline := time.Now().Add(time.Minute); ; time.Sleep(time.Millisecond) {
		answer, err := http.Get(served.URL)
		if err != nil {
			t.Fatal(err)
		}
		if said, _ := io.ReadAll(answer.Body); string(said) == "2" {
			return
		}
		if time.Now().After(deadline) {
			t.Fatal("not done")
		}
	}
}
