package host

import (
	"cmp"
	"math"
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"
)

// mostHits is the most that one search answers.
const mostHits = 100

// Search finds the values that have a word of the query, those with more of them first. A shard has an
// index, which knows a word by its forms, and texts by their meaning: it finds more, and in a better order.
func (m *Memory) Search(query string, start, end []byte, limit uint32) []Hit {
	if m.call != nil && m.call.access == Writes {
		Refuse(SearchWrites)
	}
	asked := words(query)
	var hits []Hit
	for _, e := range m.Entries(start, end, math.MaxUint32, Ascending) {
		if !utf8.Valid(e.Value) {
			continue
		}
		held := words(string(e.Value))
		var score uint64
		for _, word := range asked {
			if slices.Contains(held, word) {
				score++
			}
		}
		if score > 0 {
			hits = append(hits, Hit{Key: e.Key, Text: string(e.Value), Score: score})
		}
	}
	slices.SortStableFunc(hits, func(a, b Hit) int { return cmp.Compare(b.Score, a.Score) })
	return hits[:min(len(hits), int(min(limit, mostHits)))]
}

func words(text string) []string {
	return strings.FieldsFunc(strings.ToLower(text), func(r rune) bool { return !unicode.IsLetter(r) && !unicode.IsDigit(r) })
}

// Writing is the format that a test has the app write, if it does.
func (m *Memory) Writing() (format uint32, older bool) { return m.Older, m.Older != 0 }

// Ask says that there is no graph here.
func (m *Memory) Ask([]byte, Eyes) ([]byte, error) {
	return nil, &GraphError{Internal, "there is no graph in memory: ask it in a space"}
}
