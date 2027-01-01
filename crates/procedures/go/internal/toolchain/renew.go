package toolchain

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
)

// Renew rewrites this module, whose root is dir, so that it builds apps with the version of Go. The edits
// stay as they are: where one no longer fits, it is an error that says which, and nothing is written.
func Renew(ctx context.Context, dir, version string) error {
	t := &Toolchain{program: "go", env: append(os.Environ(), "GOTOOLCHAIN="+version)}
	root, err := t.output(ctx, "env", "GOROOT")
	if err != nil {
		return err
	}
	return renew(dir, root, version)
}

// renew is [Renew] with the Go whose GOROOT is root.
func renew(dir, root, version string) error {
	var changes []string
	var failed []error
	for _, s := range slices.Concat(runtimeSources, linkerSources) {
		was, err := os.ReadFile(filepath.Join(root, "src", s.path))
		if err != nil {
			failed = append(failed, err)
			continue
		}
		now := s
		now.sum = sumOf(was)
		if _, err := now.changed(root); err != nil {
			failed = append(failed, err)
		}
		changes = append(changes, s.sum, now.sum)
	}
	if err := errors.Join(failed...); err != nil {
		return fmt.Errorf("the edits do not fit %s: %w", version, err)
	}
	number := func(version string) string { return "Go " + strings.TrimPrefix(version, "go") }
	for file, names := range map[string][]string{
		"internal/toolchain/edits.go": append(changes, `"`+Go+`"`, `"`+version+`"`),
		"README.md":                   {number(Go), number(version)},
	} {
		at := filepath.Join(dir, file)
		text, err := os.ReadFile(at)
		if err != nil {
			return err
		}
		renewed := strings.NewReplacer(names...).Replace(string(text))
		if version != Go && renewed == string(text) {
			return fmt.Errorf("%s does not name %s", at, Go)
		}
		if err := os.WriteFile(at, []byte(renewed), 0o644); err != nil {
			return err
		}
	}
	return nil
}
