package oleaph

import "github.com/perforate-org/oleaph-go/internal/host"

// Hit is a passage of a value that a search found.
type Hit[K any] struct {
	// Key is the key of the value.
	Key K
	// Passage is which of the value's passages it is, from 0.
	Passage int
	Text    string
	// Score is how well it matched, the higher the better: of use only beside those of the same search.
	Score uint64
}

// MostHits is the most that one search finds.
const MostHits = 100

// Search is the best passages for query of the values of the map, the best first and one of each value: at
// most limit, and [MostHits].
//
//	for _, hit := range notes.Search("green tea", 20) { … }
//
// A search is for a call that only reads, in a space that is searchable and whose nodes trust each other:
// elsewhere it panics with a [*Refused]. The index follows the map a moment behind: where what is no
// longer so must not show, get the keys that it finds.
//
// In memory, it finds the values that have a word of the query as it is written.
func (m Map[K, V]) Search(query string, limit int) []Hit[K] { return m.search(query, m.all(), limit) }

// SearchUnder is [Map.Search] of the entries that [Map.Under] gives: what others hold tells in nothing
// that it finds.
func (m Map[K, V]) SearchUnder[P any](first P, query string, limit int) []Hit[K] {
	return m.search(query, m.under(first), limit)
}

func (m Map[K, V]) search(query string, among span, limit int) []Hit[K] {
	found := host.DB.Search(query, among.start, among.end, uint32(min(max(limit, 0), MostHits)))
	hits := make([]Hit[K], len(found))
	for i, h := range found {
		hits[i] = Hit[K]{m.keyOf(h.Key), int(h.Passage), h.Text, h.Score}
	}
	return hits
}
