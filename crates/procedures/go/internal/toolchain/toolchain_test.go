package toolchain

import (
	"os"
	"path/filepath"
	"testing"
)

// goAt is a directory with what tells a Go, its VERSION.
func goAt(t *testing.T, version string) string {
	t.Helper()
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "VERSION"), []byte(version), 0o600); err != nil {
		t.Fatal(err)
	}
	return root
}

func placedAt(t *testing.T, root, own, version string) {
	t.Helper()
	if err := placed(root, own); err != nil {
		t.Fatal(err)
	}
	if said, err := os.ReadFile(filepath.Join(own, "VERSION")); err != nil || string(said) != version {
		t.Fatalf("placed %q (%v), not %q", said, err, version)
	}
	left, err := os.ReadDir(filepath.Dir(own))
	if err != nil || len(left) != 1 {
		t.Fatalf("%v is left beside it (%v)", left, err)
	}
}

func TestAGoIsPlacedOnceAndAgainWhenItIsGone(t *testing.T) {
	own := filepath.Join(t.TempDir(), "cache", "go")
	first := goAt(t, "first")
	placedAt(t, first, own, "first")
	placedAt(t, goAt(t, "second"), own, "first")
	if err := os.RemoveAll(first); err != nil {
		t.Fatal(err)
	}
	placedAt(t, goAt(t, "third"), own, "third")
}
