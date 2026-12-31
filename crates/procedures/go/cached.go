package oleaph

import (
	"encoding/base64"
	"fmt"
	"math/rand/v2"
	"net/http"
	"slices"
	"strings"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Caching is how long the nodes may serve an answer again without a call of the app.
type Caching struct {
	// Tags is what the answer shows: it is drawn anew once any was given to [Invalidate].
	Tags []string
	// MaxAge is how long the answer is fresh: as long as its tags hold, if zero.
	MaxAge time.Duration
	// Stale is how long after that it is still served, as another is drawn.
	Stale time.Duration
}

// tags is a number for each tag, which grows with whatever the tag stands for: what the SDK for
// JavaScript keeps too.
var tags = NewMap[string, int64]("oleaph.tags")

// mostStep is the most that a tag's number grows by, at random. Nodes keep answers on disk, and a space
// can go back to what it was. If the number grew by one, it would then come to what an answer drawn
// before that carries, though something else had changed.
const mostStep = 1 << 20

// Cache has every node keep the answer to a GET, and serve it again to all who ask for the same address,
// for as long as caching says. Call it before anything is written, in the call that reads what the
// answer shows.
//
//	oleaph.Cache(w, oleaph.Caching{Tags: []string{"item:" + id}})
//
// A node keeps an answer to a request without cookies or any other header of the visitor's, so none is
// served to another visitor. One that sets a cookie, or has more than 128 tags, is not kept.
func Cache(w http.ResponseWriter, caching Caching) {
	var holding []string
	for _, tag := range distinct(caching.Tags) {
		held := base64.RawURLEncoding.EncodeToString(tags.at(tag))
		if number, ok := tags.Get(tag); ok {
			held += "=" + base64.RawURLEncoding.EncodeToString(tags.held.bytes(number))
		}
		holding = append(holding, held)
	}
	if len(holding) > 0 {
		w.Header().Set("Oleaph-Kept-While", strings.Join(holding, ", "))
	}
	if caching.MaxAge > 0 {
		fresh := fmt.Sprintf("max-age=%d", int(caching.MaxAge.Seconds()))
		if caching.Stale > 0 {
			fresh += fmt.Sprintf(", stale-while-revalidate=%d", int(caching.Stale.Seconds()))
		}
		w.Header().Set("CDN-Cache-Control", fresh)
	}
}

// Invalidate has every answer that shows any of these tags drawn anew when it is next asked for. It is a
// write: call it with those that change what the tags stand for.
func Invalidate(changed ...string) {
	for _, tag := range distinct(changed) {
		Add(tags, tag, 1+rand.Int64N(mostStep))
	}
}

func distinct(names []string) []string { return slices.Compact(slices.Sorted(slices.Values(names))) }

// Publish sends message, text if it is a string, to every WebSocket that listens on channel, on every
// node, once this call applies: at most once, and in the order that calls apply. What must not be lost
// is written too, and read again. It is a write.
func Publish[M Said](channel string, message M) {
	host.DB.Send(host.Published{Channel: channel, Said: saidOf(message)})
}
