package formats

import (
	"reflect"
	"strings"
	"testing"

	"github.com/perforate-org/oleaph-go/internal/layout"
)

func TestWrongMigrationsAreFoundAsTheyAreDeclared(t *testing.T) {
	of := &Data{Prefix: []byte("a"), Holds: reflect.TypeFor[string]()}
	to := func(before, after reflect.Type) *Change { return &Change{Before: before, After: after} }
	bytes := &Data{Prefix: []byte("v")}
	number, text := reflect.TypeFor[int](), reflect.TypeFor[string]()
	for why, all := range map[string]map[int][]Migration{
		"there is no migration 2":           {3: nil},
		"there is no migration 3":           {2: {{}}, 4: {{}}},
		"migration 2 makes a int":           {2: {{Of: of, Change: to(text, number)}}},
		"migration 2 makes a string, and a": {2: {{Of: of, Change: to(text, text)}}, 3: {{Of: of, Change: to(number, text)}}},
		"is of a volume":                    {2: {{Of: bytes, Change: to(text, text)}}},
	} {
		func() {
			defer func() {
				if said, _ := recover().(string); !strings.Contains(said, why) {
					t.Errorf("%q, not %q", said, why)
				}
				kept, last = map[string]*Kept{}, layout.FirstFormat
			}()
			Declare(all)
		}()
	}
}
