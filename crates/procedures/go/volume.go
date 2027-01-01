package oleaph

import (
	"encoding/binary"
	"fmt"
	"io"
	"math"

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
func (v Volume) Pages() int { return int(v.has().end) }

// Size is how many bytes it has, those dropped included.
func (v Volume) Size() int64 { return int64(v.Pages()) * PageSize }

// Grow adds n pages of zeros at its end, and returns how many it had. It panics if that is more than
// a volume has: 2^32-1.
func (v Volume) Grow(n int) int {
	has := v.has()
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
	has := v.within(offset)
	room := max(int64(has.end)*PageSize-offset, 0)
	var err error
	if int64(len(p)) > room {
		p, err = p[:room], io.EOF
	}
	held := v.pages()
	for page, part := range parts(p, offset) {
		clear(part.bytes[copy(part.bytes, from(held.Get(page), part.at)):])
	}
	return len(p), err
}

// WriteAt writes p from offset on. It panics if not all of that is in the pages it has: see
// [Volume.Grow].
func (v Volume) WriteAt(p []byte, offset int64) (int, error) {
	if has := v.within(offset); int64(len(p)) > int64(has.end)*PageSize-offset {
		host.Refuse(fmt.Sprintf("%d bytes from %d on do not fit in a volume of %d pages", len(p), offset, has.end))
	}
	held := v.pages()
	for page, part := range parts(p, offset) {
		was := held.Get
		if len(part.bytes) == PageSize {
			was = func(uint32) []byte { return nil }
		}
		all := make([]byte, PageSize)
		copy(all, was(page))
		copy(all[part.at:], part.bytes)
		held.Put(page, all, host.Lasts)
	}
	return len(p), nil
}

// DropBefore drops the pages before page and frees their room: no other page moves, and no read or
// write reaches them any more. It panics if there is no such page.
func (v Volume) DropBefore(page int) {
	has := v.has()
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

func (v Volume) has() extent {
	var held [8]byte
	copy(held[:], v.pages().Extent())
	return extent{binary.LittleEndian.Uint32(held[4:]), binary.LittleEndian.Uint32(held[:])}
}

func (v Volume) have(e extent) {
	held := binary.LittleEndian.AppendUint32(nil, e.end)
	v.pages().SetExtent(binary.LittleEndian.AppendUint32(held, e.first))
}

// within is the pages it has, where offset is not before them.
func (v Volume) within(offset int64) extent {
	has := v.has()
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
