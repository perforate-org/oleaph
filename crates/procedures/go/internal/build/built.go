package build

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"github.com/perforate-org/oleaph-go/internal/toolchain"
)

// builtSection is the custom section of an app that says what it was built with and from: `oleaph-wasm`
// reads it (`built`).
const builtSection = "oleaph:built"

// sdk is the module that an app is built with, which says with which Go.
const sdk = "github.com/perforate-org/oleaph-go"

// built is what an app says of its build.
type built struct {
	Go string `json:"go"`
	// SDK is the version of sdk: none, when it is a copy that lies elsewhere.
	SDK string `json:"sdk,omitempty"`
	// Commit is that of git whose files the app is built from: none, unless those are all as it has them.
	// The version of sdk alone may be another, so that a build with a later one is still of the commit.
	Commit string `json:"commit,omitempty"`
}

// tell is the app with what it says of its build, which was of the module in dir.
func tell(ctx context.Context, app []byte, dir, sdkVersion string) ([]byte, error) {
	commit, err := commitOf(ctx, dir)
	if err != nil {
		fmt.Fprintf(os.Stderr, "oleaph-go: the app does not say of which commit it is: %v\n", err)
	}
	said, err := json.Marshal(built{Go: toolchain.Go, SDK: sdkVersion, Commit: commit})
	if err != nil {
		return nil, err
	}
	return withSection(app, builtSection, said), nil
}

// commitOf is the commit that has the files of the module in dir as they are, or why there is none.
func commitOf(ctx context.Context, dir string) (string, error) {
	git := func(args ...string) ([]byte, error) {
		cmd := exec.CommandContext(ctx, "git", args...)
		cmd.Dir = dir
		out, err := cmd.Output()
		if failed, ok := err.(*exec.ExitError); ok {
			said, _, _ := strings.Cut(string(failed.Stderr), "\n")
			return nil, fmt.Errorf("git %s: %s", args[0], said)
		}
		return out, err
	}
	head, err := git("rev-parse", "HEAD")
	if err != nil {
		return "", err
	}
	// The sums follow from go.mod, which is looked at below.
	changed, err := git("status", "--porcelain", "-z", "--", ":/", ":(exclude)go.mod", ":(exclude)go.sum")
	if err != nil {
		return "", err
	}
	if first, _, some := bytes.Cut(changed, []byte{0}); some {
		return "", fmt.Errorf("%s is not as in the last commit", first[min(len("?? "), len(first)):])
	}
	kept, err := git("show", "HEAD:./go.mod")
	if err != nil {
		return "", err
	}
	now, err := os.ReadFile(filepath.Join(dir, "go.mod"))
	if err != nil {
		return "", err
	}
	was, err := needs(ctx, kept)
	if err != nil {
		return "", err
	}
	is, err := needs(ctx, now)
	if err != nil {
		return "", err
	}
	if was != is {
		return "", fmt.Errorf("go.mod is not as in the last commit, by more than the version of %s", sdk)
	}
	return strings.TrimSpace(string(head)), nil
}

// needs is what the go.mod says that the module's own code is built with, but for the version of sdk.
func needs(ctx context.Context, mod []byte) (string, error) {
	file, err := os.CreateTemp("", "go.*.mod")
	if err != nil {
		return "", err
	}
	defer os.Remove(file.Name())
	_, err = file.Write(mod)
	if closed := file.Close(); err == nil {
		err = closed
	}
	if err != nil {
		return "", err
	}
	out, err := exec.CommandContext(ctx, "go", "mod", "edit", "-json", file.Name()).Output()
	if err != nil {
		return "", err
	}
	var said struct {
		Module  struct{ Path string }
		Require []struct {
			Path, Version string
			// What sdk needs comes with it.
			Indirect bool
		}
		Replace, Exclude json.RawMessage
	}
	if err := json.Unmarshal(out, &said); err != nil {
		return "", err
	}
	var all strings.Builder
	fmt.Fprintln(&all, said.Module.Path)
	for _, needed := range said.Require {
		if needed.Path != sdk && !needed.Indirect {
			fmt.Fprintln(&all, needed.Path, needed.Version)
		}
	}
	fmt.Fprintf(&all, "%s\n%s\n", said.Replace, said.Exclude)
	return all.String(), nil
}
