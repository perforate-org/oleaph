package calls

import (
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"
)

// once is a body that panics if it is asked for anything after it ended, or to close twice.
type once struct{ ended, closed bool }

func (o *once) Read(to []byte) (int, error) {
	if o.ended {
		panic("read after its end")
	}
	o.ended = true
	return copy(to, "said"), io.EOF
}

func (o *once) Close() error {
	if o.closed {
		panic("closed twice")
	}
	o.closed = true
	return nil
}

func TestABodyIsReadPastItsEnd(t *testing.T) {
	answer := Of(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		for _, want := range []string{"said", ""} {
			if said, err := io.ReadAll(r.Body); string(said) != want || err != nil {
				t.Errorf("%q, %v", said, err)
			}
		}
		_, _ = r.Body.Close(), r.Body.Close()
		if _, err := r.Body.Read(make([]byte, 1)); !errors.Is(err, http.ErrBodyReadAfterClose) {
			t.Error(err)
		}
	}), httptest.NewRequest("POST", "/", &once{}))
	if answer.Failed() {
		t.Error("it panicked")
	}
}
