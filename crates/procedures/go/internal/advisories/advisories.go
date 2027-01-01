// Package advisories knows the vulnerabilities of Go itself, by the database that the Go project keeps:
// https://go.dev/doc/security/vuln/database.
package advisories

import (
	"context"
	"encoding/json"
	"fmt"
	"go/version"
	"net/http"
	"slices"
	"strings"
	"time"
)

// Source is where the database is.
const Source = "https://vuln.go.dev"

// Flaw is a vulnerability that a version of Go has.
type Flaw struct {
	// ID names it, as GO-2026-1234.
	ID string
	// Summary says what it is.
	Summary string
	// Fixed is the version of the same line that has it no more, such as go1.27.6: none, if it is empty.
	Fixed string
}

// The parts of the Go project that the database tells of: the packages that apps are linked with, and
// the tools that build them.
var parts = []string{"stdlib", "toolchain"}

// Of is the flaws that the version of Go has, such as go1.27.5, by the database at source.
func Of(ctx context.Context, source, goVersion string) ([]Flaw, error) {
	if !version.IsValid(goVersion) {
		return nil, fmt.Errorf("%q is no version of Go", goVersion)
	}
	var index []struct {
		Path  string
		Vulns []struct {
			ID string
			// Fixed is the last version that fixes it, whatever the line.
			Fixed string
		}
	}
	if err := read(ctx, source+"/index/modules.json", &index); err != nil {
		return nil, err
	}
	var ids []string
	for _, module := range index {
		if !slices.Contains(parts, module.Path) {
			continue
		}
		for _, flaw := range module.Vulns {
			if flaw.Fixed == "" || version.Compare(goVersion, named(flaw.Fixed)) < 0 {
				ids = append(ids, flaw.ID)
			}
		}
	}
	slices.Sort(ids)
	var flaws []Flaw
	for _, id := range slices.Compact(ids) {
		var told entry
		if err := read(ctx, source+"/ID/"+id+".json", &told); err != nil {
			return nil, err
		}
		if fixed, has := told.in(goVersion); has {
			flaws = append(flaws, Flaw{id, told.Summary, fixed})
		}
	}
	return flaws, nil
}

// Fix is the least version of the line of goVersion that has none of the flaws, or "" if they are not all
// fixed in that line, or are none.
func Fix(flaws []Flaw) (fix string) {
	for _, flaw := range flaws {
		if flaw.Fixed == "" {
			return ""
		}
		if version.Compare(flaw.Fixed, fix) > 0 {
			fix = flaw.Fixed
		}
	}
	return fix
}

// entry is what the database tells of a flaw, in the format of https://ossf.github.io/osv-schema.
type entry struct {
	Summary   string
	Withdrawn string
	Affected  []struct {
		Package struct{ Name string }
		Ranges  []struct{ Events []event }
	}
}

// event is where a range of versions with the flaw begins, or where it ends.
type event struct{ Introduced, Fixed string }

// in says whether the version has the flaw, and what of its line does not.
func (e entry) in(goVersion string) (fixed string, has bool) {
	if e.Withdrawn != "" {
		return "", false
	}
	for _, affected := range e.Affected {
		if !slices.Contains(parts, affected.Package.Name) {
			continue
		}
		for _, span := range affected.Ranges {
			within := false
			for _, at := range span.Events {
				switch {
				case at.Introduced != "":
					within = at.Introduced == "0" || version.Compare(named(at.Introduced), goVersion) <= 0
				case within && version.Compare(goVersion, named(at.Fixed)) < 0:
					if fix := named(at.Fixed); version.Lang(fix) == version.Lang(goVersion) {
						return fix, true
					}
					return "", true
				default:
					within = false
				}
			}
			if within {
				return "", true
			}
		}
	}
	return "", false
}

// named is the version of Go that the database writes as a semantic version: go1.28rc1 for 1.28.0-rc.1,
// and go1.28, which comes before all that is of that line, for 1.28.0-0.
func named(semantic string) string {
	release, before, early := strings.Cut(semantic, "-")
	if !early {
		return "go" + release
	}
	line := "go" + strings.TrimSuffix(release, ".0")
	if before == "0" {
		return line
	}
	return line + strings.ReplaceAll(before, ".", "")
}

func read(ctx context.Context, url string, into any) error {
	ctx, done := context.WithTimeout(ctx, time.Minute)
	defer done()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return err
	}
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()
	if res.StatusCode != http.StatusOK {
		return fmt.Errorf("%s: %s", url, res.Status)
	}
	if err := json.NewDecoder(res.Body).Decode(into); err != nil {
		return fmt.Errorf("%s: %w", url, err)
	}
	return nil
}
