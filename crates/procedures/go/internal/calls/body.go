package calls

import (
	"io"
	"net/http"
)

// body is a request's, which may be read after its end and after it is closed: what it reads from may not.
type body struct {
	from   io.ReadCloser
	ended  error
	closed bool
}

func (b *body) Read(to []byte) (int, error) {
	if b.ended != nil {
		return 0, b.ended
	}
	n, err := b.from.Read(to)
	b.ended = err
	return n, err
}

func (b *body) Close() error {
	if b.closed {
		return nil
	}
	b.closed, b.ended = true, http.ErrBodyReadAfterClose
	return b.from.Close()
}
