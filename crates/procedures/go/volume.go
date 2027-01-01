package oleaph

import (
	"encoding/binary"
	"fmt"
	"io"
	"math"
	"reflect"

	"github.com/perforate-org/oleaph-go/internal/formats"
	"github.com/perforate-org/oleaph-go/internal/host"
	"github.com/perforate-org/oleaph-go/internal/layout"
	"github.com/perforate-org/oleaph-go/internal/pages"
)

// PageSize is how many bytes a page of a [Volume] is.
const PageSize = pages.Size

// Volume is bytes that an app lays out itself, in pages of [PageSize], for a structure that maps do
// not make well. It is read and written at any byte, as an [io.ReaderAt] and an [io.WriterAt], and
// grows by pages, of zeros at first.
type Volume struct{ scope Scope }

var _ interface {
	io.ReaderAt
	io.WriterAt
} = Volume{}

// NewVolume declares the volume name. Declare it once, in a variable of the package.
//
//	var text = oleaph.NewVolume("text")
//
//	if text.Pages() == 0 {
//		text.Grow(1)
//	}
//	text.WriteAt([]byte("hello"), 100)
func NewVolume(name string) Volume { return Volume{scopeNamed(name)} }

// Of is the volume for key: there is one for each.
func (v Volume) Of[P Part](key P) Volume { return Volume{scopeOf(v.scope, key)} }

// InPlot is the volume in the plot: all that lies in one plot lies on one shard.
func (v Volume) InPlot[P any](plot P) Volume { return Volume{v.scope.in(plot)} }

// Pages is how many pages it has, those dropped included: none before it grows.
func (v Volume) Pages() int { return int(v.has(reads).end) }

// Size is how many bytes it has, those dropped included.
func (v Volume) Size() int64 { return int64(v.Pages()) * PageSize }

// Grow adds n pages of zeros at its end, and returns how many it had. It panics if that is more than
// a volume has: 2^32-1.
func (v Volume) Grow(n int) int {
	has := v.has(writes)
	if n < 0 || n > math.MaxUint32-int(has.end) {
		panic(fmt.Sprintf("oleaph: a volume of %d pages does not grow by %d", has.end, n))
	}
	if n > 0 {
		v.have(extent{has.first, has.end + uint32(n)})
	}
	return int(has.end)
}

// ReadAt fills p with the bytes from offset on: fewer, and [io.EOF], where the volume ends before. It
// panics if they begin in a page that was dropped.
func (v Volume) ReadAt(p []byte, offset int64) (int, error) {
	has := v.within(reads, offset)
	room := max(int64(has.end)*PageSize-offset, 0)
	var err error
	if int64(len(p)) > room {
		p, err = p[:room], io.EOF
	}
	held := v.pages()
	for page, part := range parts(p, offset) {
		clear(part.bytes[copy(part.bytes, from(held.Get(int64(page)).Bytes, part.at)):])
	}
	return len(p), err
}

// WriteAt writes p from offset on. It panics if not all of that is in the pages it has: see
// [Volume.Grow].
func (v Volume) WriteAt(p []byte, offset int64) (int, error) {
	if has := v.within(writes, offset); int64(len(p)) > int64(has.end)*PageSize-offset {
		host.Refuse(fmt.Sprintf("%d bytes from %d on do not fit in a volume of %d pages", len(p), offset, has.end))
	}
	held, format := v.pages(), v.newest()
	for page, part := range parts(p, offset) {
		all := make([]byte, PageSize)
		if len(part.bytes) < PageSize {
			copy(all, held.Get(int64(page)).Bytes)
		}
		copy(all[part.at:], part.bytes)
		held.Put(int64(page), pages.Held{Format: format, Bytes: all}, host.Lasts)
	}
	return len(p), nil
}

// DropBefore drops the pages before page and frees their room: no other page moves, and no read or
// write reaches them any more. It panics if there is no such page.
func (v Volume) DropBefore(page int) {
	has := v.has(writes)
	if page < 0 || page > int(has.end) {
		panic(fmt.Sprintf("oleaph: page %d is not in a volume of %d", page, has.end))
	}
	if first := uint32(page); first > has.first {
		v.have(extent{first, has.end})
		v.pages().Drop(has.first, first)
	}
}

func (v Volume) pages() pages.Pages { return pages.Under(v.scope.keys(layout.AVolume)) }

// An extent is the pages that a volume has: from first up to end.
type extent struct{ first, end uint32 }

// use is what is to be done with the bytes of a volume.
type use int

const (
	reads use = iota
	writes
)

// has is its pages, once its bytes are as the app knows them: in the database, if they are to be written.
func (v Volume) has(to use) extent {
	v.renew(to)
	return v.extent()
}

// extent is its pages, whatever its bytes are.
func (v Volume) extent() extent {
	var held [8]byte
	copy(held[:], v.pages().Extent())
	return extent{binary.LittleEndian.Uint32(held[4:]), binary.LittleEndian.Uint32(held[:])}
}

func (v Volume) have(e extent) {
	held := binary.LittleEndian.AppendUint32(nil, e.end)
	held = binary.LittleEndian.AppendUint32(held, e.first)
	v.pages().SetExtent(pages.Held{Format: v.newest(), Bytes: held})
}

// newest is the format that the last change of it makes, as none has a way back: but while a test writes as
// the app did before that.
func (v Volume) newest() uint32 {
	if of, _ := formats.Of(v.scope.keys(layout.AVolume)); of != nil {
		return of.At(formats.Writing())
	}
	return layout.FirstFormat
}

// renew has its bytes be as the last change makes them.
func (v Volume) renew(to use) {
	held := v.pages()
	switch held.Stage() {
	case pages.Changing:
		// The change itself asks.
		return
	case pages.Uncopied:
		beside, newest := held.Get(pages.Beside), v.newest()
		if len(beside.Bytes) == 0 || beside.Format == newest {
			return
		}
		changes := v.changes(beside.Format)
		if v.extent().end > pages.Together {
			host.Refuse("a volume of more than 16 MiB is not written again at once")
		}
		held.Change(func() {
			for _, c := range changes {
				c.Up(reflect.ValueOf(v))
			}
		})
	}
	if to == writes {
		held.WriteCopy(v.newest())
	}
}

// changes is those since the format.
func (v Volume) changes(format uint32) []*formats.Change {
	err := fmt.Errorf("the app knows no format %d of it", format)
	if of, _ := formats.Of(v.scope.keys(layout.AVolume)); of != nil {
		var changes []*formats.Change
		if changes, err = of.Since(format); err == nil {
			return changes
		}
	}
	host.Refuse(fmt.Sprintf("a volume cannot be read: %v", err))
	return nil
}

func (v Volume) data() *formats.Data {
	data := dataOf[Volume](v.scope.keys(layout.AVolume))
	data.Holds = nil
	data.Pages = func(prefix []byte, slot int64, _ uint32) {
		v := Volume{Scope{prefix[:len(prefix)-1]}}
		v.renew(writes)
		// One that the volume does not have any more is left alone by that.
		if held := v.pages().Get(slot); len(held.Bytes) > 0 && held.Format != v.newest() {
			v.pages().Put(slot, pages.Held{Format: v.newest(), Bytes: held.Bytes}, host.Lasts)
		}
	}
	return data
}

// within is the pages it has, where offset is not before them.
func (v Volume) within(to use, offset int64) extent {
	has := v.has(to)
	if offset < int64(has.first)*PageSize {
		host.Refuse(fmt.Sprintf("byte %d is before the first page of the volume, %d", offset, has.first))
	}
	return has
}

// A part is what of some bytes lies in one page, from the byte at of that on.
type part struct {
	bytes []byte
	at    int
}

// parts is p, which lies from offset on, page by page.
func parts(p []byte, offset int64) func(func(uint32, part) bool) {
	return func(yield func(uint32, part) bool) {
		for len(p) > 0 {
			at := int(offset % PageSize)
			n := min(len(p), PageSize-at)
			if !yield(uint32(offset/PageSize), part{p[:n], at}) {
				return
			}
			p, offset = p[n:], offset+int64(n)
		}
	}
}

// from is the bytes of held from at on.
func from(held []byte, at int) []byte { return held[min(at, len(held)):] }
