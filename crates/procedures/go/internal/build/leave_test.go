package build

import (
	"os"
	"path/filepath"
	"testing"
)

func TestAnAppIsLeftInAFileOrInTheFolderThatDeployTakes(t *testing.T) {
	dir := t.TempDir()
	file, folder := filepath.Join(dir, "app.wasm"), filepath.Join(dir, "dist", "oleaph")
	for _, to := range []string{file, folder} {
		if err := leave(to, []byte("app")); err != nil {
			t.Fatal(err)
		}
	}
	for at, want := range map[string]string{
		file:                              "app",
		filepath.Join(folder, "app.wasm"): "app",
		filepath.Join(folder, "app.json"): "{\"format\": 1}\n",
	} {
		if held, err := os.ReadFile(at); err != nil || string(held) != want {
			t.Errorf("%s holds %q (%v), not %q", at, held, err, want)
		}
	}
}
