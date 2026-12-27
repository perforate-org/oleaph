package main

import (
	"bufio"
	"cmp"
	"errors"
	"fmt"
	"io"
	"net"
	"strconv"
	"strings"
	"time"
)

// Conn speaks to a node as a Redis client does. A small client of our own
// never sends a command again behind our back.
type Conn struct {
	conn  net.Conn
	in    *bufio.Reader
	limit time.Duration
}

// Refused is an error the server answered with.
type Refused string

func (r Refused) Error() string { return string(r) }

// Dial connects to addr. Each answer may take up to limit.
func Dial(addr string, limit time.Duration) (*Conn, error) {
	conn, err := net.DialTimeout("tcp", addr, limit)
	if err != nil {
		return nil, err
	}
	return &Conn{conn: conn, in: bufio.NewReader(conn), limit: limit}, nil
}

// Close ends the connection.
func (c *Conn) Close() { _ = c.conn.Close() }

// Do sends one command and reads its answer: a string, a number too, nil, or
// a []any of answers. The answer is an error of type Refused if the server
// said one.
func (c *Conn) Do(args ...string) (any, error) {
	var out strings.Builder
	fmt.Fprintf(&out, "*%d\r\n", len(args))
	for _, arg := range args {
		fmt.Fprintf(&out, "$%d\r\n%s\r\n", len(arg), arg)
	}
	if err := c.conn.SetDeadline(time.Now().Add(c.limit)); err != nil {
		return nil, err
	}
	if _, err := io.WriteString(c.conn, out.String()); err != nil {
		return nil, err
	}
	return c.answer()
}

func (c *Conn) answer() (any, error) {
	line, err := c.in.ReadString('\n')
	if line = strings.TrimSuffix(line, "\r\n"); err != nil || line == "" {
		return nil, cmp.Or(err, errors.New("an empty line for an answer"))
	}
	switch rest := line[1:]; line[0] {
	case '+', ':':
		return rest, nil
	case '-':
		return nil, Refused(rest)
	case '$', '*':
		read := c.text
		if line[0] == '*' {
			read = c.many
		}
		return sized(rest, read)
	default:
		return nil, fmt.Errorf("not an answer: %q", line)
	}
}

// sized reads an answer of the size that text says; below zero, none.
func sized(text string, read func(int) (any, error)) (any, error) {
	size, err := strconv.Atoi(text)
	if err != nil || size < 0 {
		return nil, err
	}
	return read(size)
}

func (c *Conn) text(size int) (any, error) {
	body := make([]byte, size+2)
	_, err := io.ReadFull(c.in, body)
	return string(body[:size]), err
}

func (c *Conn) many(size int) (any, error) {
	answers := make([]any, size)
	for i := range answers {
		var err error
		if answers[i], err = c.answer(); err != nil {
			return nil, err
		}
	}
	return answers, nil
}
