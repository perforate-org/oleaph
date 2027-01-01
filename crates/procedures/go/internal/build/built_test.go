package build

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestTheCommitOfABuild(t *testing.T) {
	dir := t.TempDir()
	write := func(name, text string) {
		t.Helper()
		if err := os.WriteFile(filepath.Join(dir, name), []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	git := func(args ...string) string {
		t.Helper()
		cmd := exec.Command("git", append([]string{"-c", "user.name=a", "-c", "user.email=a@example.com", "-c", "commit.gpgsign=false"}, args...)...)
		cmd.Dir = dir
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	const mod = "module shop\n\ngo 1.27\n\nrequire (\n\tgithub.com/perforate-org/oleaph-go v0.3.1\n\texample.com/tea v1.2.0\n\texample.com/pot v1.0.0 // indirect\n)\n"
	if _, err := commitOf(t.Context(), dir); err == nil {
		t.Error("a directory outside of git has a commit")
	}
	git("init", "-q")
	write("go.mod", mod)
	write("main.go", "package main\n")
	write(".gitignore", "/dist\n")
	git("add", ".")
	git("commit", "-qm", "first")
	head := git("rev-parse", "HEAD")

	write("dist", "what is built is not of the commit")
	for _, as := range []struct{ what, mod string }{
		{"as it was", mod},
		{"with a later SDK", strings.Replace(mod, "v0.3.1", "v0.3.2", 1)},
		{"with what that SDK needs", strings.Replace(mod, "pot v1.0.0", "pot v1.1.0", 1)},
	} {
		write("go.mod", as.mod)
		if commit, err := commitOf(t.Context(), dir); commit != head || err != nil {
			t.Errorf("%s: %q, %v", as.what, commit, err)
		}
	}
	write("go.mod", strings.Replace(mod, "tea v1.2.0", "tea v1.3.0", 1))
	if commit, err := commitOf(t.Context(), dir); err == nil {
		t.Errorf("with another module: %q", commit)
	}
	write("go.mod", mod)
	for _, name := range []string{"main.go", "new.go"} {
		write(name, "package main // changed\n")
		if commit, err := commitOf(t.Context(), dir); err == nil || !strings.HasPrefix(err.Error(), name) {
			t.Errorf("with another %s: %q, %v", name, commit, err)
		}
		git("stash", "-u", "-q")
	}
}
