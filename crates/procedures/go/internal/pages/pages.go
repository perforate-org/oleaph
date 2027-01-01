// Package pages keeps bytes in pages, each under a key of its own: crates/procedures/guest/src/area/pages.rs
// says how.
package pages

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"math"
	"slices"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Size is how many bytes a page is.
const Size = 4096

// layout is which one the pages, and what is kept beside them, are in: the first byte of the latter.
const layout = 1

// Pages is the pages under a prefix. What it gives is not to be written to.
type Pages struct{ prefix []byte }

// Under is the pages whose keys begin with prefix.
func Under(prefix []byte) Pages { return Pages{prefix} }

// Extent is what is kept beside the pages, under the bare prefix.
func (p Pages) Extent() []byte {
	held := p.held(extent, p.prefix)
	if len(held) == 0 {
		return nil
	}
	if held[0] != layout {
		panic(fmt.Sprintf("oleaph: it is kept in layout %d, which this version of the SDK does not know", held[0]))
	}
	return held[1:]
}

// SetExtent has held be kept beside the pages.
func (p Pages) SetExtent(held []byte) {
	if held = bytes.TrimRight(held, "\x00"); len(held) > 0 {
		held = append([]byte{layout}, held...)
	}
	p.set(extent, p.prefix, held, host.Lasts)
}

// Get is what page holds, up to the zeros it ends in.
func (p Pages) Get(page uint32) []byte { return p.held(int64(page), p.key(page)) }

// Put has page hold held, which is not to be written to again, for so many milliseconds or for
// [host.Lasts].
func (p Pages) Put(page uint32, held []byte, millis uint64) {
	p.set(int64(page), p.key(page), held, millis)
}

// First is the first page from start up to end that holds anything, or else end.
func (p Pages) First(start, end uint32) uint32 {
	if start < end {
		for _, found := range host.DB.Entries(p.key(start), p.key(end), 1, host.Ascending) {
			return binary.BigEndian.Uint32(found.Key[len(p.prefix):])
		}
	}
	return end
}

// Drop drops the pages from start up to end.
func (p Pages) Drop(start, end uint32) {
	if start < end {
		host.DB.Remove(p.key(start), p.key(end), math.MaxUint32)
		Forget()
	}
}

func (p Pages) key(page uint32) []byte {
	return binary.BigEndian.AppendUint32(slices.Clip(p.prefix), page)
}

func (p Pages) held(page int64, key []byte) []byte {
	held, ok := known(p.prefix, page)
	if !ok {
		held, _ = host.DB.Get(key)
		remember(p.prefix, page, held)
	}
	return held
}

func (p Pages) set(page int64, key, held []byte, millis uint64) {
	held = bytes.TrimRight(held, "\x00")
	if len(held) == 0 {
		host.DB.Take(key)
	} else {
		host.DB.Put(key, held, millis)
	}
	remember(p.prefix, page, held)
}
