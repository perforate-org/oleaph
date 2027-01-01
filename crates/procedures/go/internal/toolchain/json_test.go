package toolchain

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// The JSON of apps passes what Go tests its own with, and does what that of Go does with any text.
func TestTheJSONOfAppsIsThatOfGo(t *testing.T) {
	if testing.Short() {
		t.Skip("it builds the tests of Go")
	}
	find := exec.Command("go", "env", "GOROOT")
	find.Env = append(os.Environ(), "GOTOOLCHAIN="+Go)
	said, err := find.Output()
	if err != nil {
		t.Fatal(err)
	}
	// The go command may be one that fetches Go: its files are not for an overlay where that puts them.
	root, err := filepath.EvalSymlinks(strings.TrimSpace(string(said)))
	if err != nil {
		t.Fatal(err)
	}
	const json = "encoding/json/"
	changed, added := []source{}, []added{
		{json + "v2/oleaph_test.go", "patches/json_oleaph_test.go.txt"},
		{json + "oleaph_test.go", "patches/json_stream_oleaph_test.go.txt"},
	}
	for _, s := range runtimeSources {
		if strings.HasPrefix(s.path, json) {
			changed = append(changed, s)
		}
	}
	for _, a := range runtimeAdded {
		if strings.HasPrefix(a.path, json) {
			added = append(added, a)
		}
	}
	dir := t.TempDir()
	linked := filepath.Join(dir, "go")
	if err := os.Symlink(root, linked); err != nil {
		t.Fatal(err)
	}
	tools := &Toolchain{kept: dir}
	if err := tools.overlay(linked, overlayFile, changed, added...); err != nil {
		t.Fatal(err)
	}
	test := exec.Command(filepath.Join(linked, "bin", "go"), "test", "-overlay="+tools.at(overlayFile), json+"...")
	test.Dir = dir
	test.Env = append(os.Environ(), "GOROOT="+linked, "GOTOOLCHAIN=local", "GOFLAGS=", "GOOS=", "GOARCH=")
	if out, err := test.CombinedOutput(); err != nil {
		t.Errorf("%v\n%s", err, out)
	}
}
