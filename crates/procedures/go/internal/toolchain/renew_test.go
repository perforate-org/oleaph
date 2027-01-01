package toolchain

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// copied is a copy of the files that a renewal writes, and of those of Go that are changed, each with a
// comment more, as another version has.
func copied(t *testing.T) (dir, root string) {
	t.Helper()
	dir, root = t.TempDir(), t.TempDir()
	put := func(at, text string) {
		if err := os.MkdirAll(filepath.Dir(at), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(at, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	read := func(at string) string {
		text, err := os.ReadFile(at)
		if err != nil {
			t.Fatal(err)
		}
		return string(text)
	}
	for _, file := range []string{"internal/toolchain/edits.go", "README.md"} {
		put(filepath.Join(dir, file), read(filepath.Join("../..", file)))
	}
	for _, s := range slices.Concat(runtimeSources, linkerSources) {
		text := ""
		for _, e := range s.edits {
			text += e.from + "// apart\n"
		}
		put(filepath.Join(root, "src", s.path), text)
	}
	return dir, root
}

func TestTheModuleComesToAnotherGo(t *testing.T) {
	dir, root := copied(t)
	if err := renew(dir, root, "go1.99.1"); err != nil {
		t.Fatal(err)
	}
	edits, _ := os.ReadFile(filepath.Join(dir, "internal/toolchain/edits.go"))
	readme, _ := os.ReadFile(filepath.Join(dir, "README.md"))
	if !strings.Contains(string(edits), `const Go = "go1.99.1"`) || !strings.Contains(string(readme), "with Go 1.99.1,") {
		t.Error("the version is not named")
	}
	for _, s := range slices.Concat(runtimeSources, linkerSources) {
		text, _ := os.ReadFile(filepath.Join(root, "src", s.path))
		if strings.Contains(string(edits), s.sum) || !strings.Contains(string(edits), sumOf(text)) {
			t.Errorf("the sum of %s is not renewed", s.path)
		}
	}
}

func TestAGoThatTheEditsDoNotFitIsLeft(t *testing.T) {
	dir, root := copied(t)
	at := filepath.Join(root, "src", runtimeSources[0].path)
	if err := os.WriteFile(at, []byte("package runtime\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	was, _ := os.ReadFile(filepath.Join(dir, "README.md"))
	if err := renew(dir, root, "go1.99.1"); err == nil || !strings.Contains(err.Error(), runtimeSources[0].path) {
		t.Error(err)
	}
	if now, _ := os.ReadFile(filepath.Join(dir, "README.md")); string(now) != string(was) {
		t.Error("something is written")
	}
}
