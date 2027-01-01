// Package toolchain links Go apps so that they share the standard library, with Go's own compiler and
// a runtime and a linker that it changes a little and builds on the machine of who builds the app.
package toolchain

import (
	"bytes"
	"context"
	"crypto/sha256"
	"embed"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

//go:embed patches
var patches embed.FS

// The packages that say what of the standard library apps share: one loads it, and a program uses it.
const (
	basePackage = "github.com/perforate-org/oleaph-go/internal/base"
	baseProgram = basePackage + "/program"
)

// LinkCommand is the argument that has this program stand in for a tool of Go: what follows is the
// tool and its arguments.
const LinkCommand = "link-with"

// The variables that tell the linker, and this program standing in for it, of the base.
const (
	linkerVar   = "OLEAPH_LINKER"
	packagesVar = "OLEAPH_BASE_PACKAGES"
	baseVar     = "OLEAPH_BASE"
	baseToVar   = "OLEAPH_BASE_TO"
)

// Toolchain builds apps.
type Toolchain struct {
	// kept is where what it is made of lies: the overlay, the linker and the base.
	kept string
	// cache is where what other versions are made of lies too.
	cache string
	// program is the go that is run, with env.
	program string
	env     []string
}

// The files in kept.
const (
	overlayFile  = "overlay.json"
	linkerFile   = "link"
	packagesFile = "packages"
	baseFile     = "base"
)

// Ready is the toolchain, built if this machine has none for this version of Go yet.
func Ready(ctx context.Context) (*Toolchain, error) {
	cache, err := os.UserCacheDir()
	if err != nil {
		return nil, err
	}
	t := &Toolchain{
		cache:   filepath.Join(cache, "oleaph-go"),
		program: "go",
		env:     append(os.Environ(), "GOTOOLCHAIN="+Go),
	}
	root, err := t.rooted(ctx)
	if err != nil {
		return nil, err
	}
	name, err := t.made(ctx)
	if err != nil {
		return nil, err
	}
	// The overlay names files in GOROOT, so another has another.
	t.kept = filepath.Join(t.cache, fmt.Sprintf("%s-%x", name, sha256.Sum256([]byte(root)))[:40])
	if _, err := os.Stat(filepath.Join(t.kept, baseFile)); err == nil {
		return t, nil
	}
	fmt.Fprintf(os.Stderr, "oleaph-go: preparing %s for apps, once\n", Go)
	// What is half made is never taken for the whole: the base comes last, by a rename.
	if err := os.MkdirAll(t.kept, 0o755); err != nil {
		return nil, err
	}
	return t, t.make(ctx, root)
}

// rooted is GOROOT, outside the module cache: a Go that another one has downloaded lies there, where go
// lets no overlay replace a file. That one is run from a place of its own.
func (t *Toolchain) rooted(ctx context.Context) (string, error) {
	root, err := t.output(ctx, "env", "GOROOT")
	if err != nil {
		return "", err
	}
	modules, err := t.output(ctx, "env", "GOMODCACHE")
	if err != nil {
		return "", err
	}
	if within, err := filepath.Rel(modules, root); err != nil || !filepath.IsLocal(within) {
		return root, nil
	}
	own := filepath.Join(t.cache, fmt.Sprintf("%s-%x", Go, sha256.Sum256([]byte(root)))[:20])
	if err := placed(root, own); err != nil {
		return "", fmt.Errorf("cannot place %s: %w", Go, err)
	}
	t.program = filepath.Join(own, "bin", "go")
	t.env = append(t.env, "GOTOOLCHAIN=local", "GOROOT="+own)
	return own, nil
}

// placed has root at own too: by a link, or a copy where the system lets this user make none.
func placed(root, own string) error {
	if _, err := os.Stat(filepath.Join(own, "VERSION")); err == nil {
		return nil
	}
	dir := filepath.Dir(own)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	// By a rename, as another build may do the same at this moment.
	partial, err := os.MkdirTemp(dir, "go")
	if err != nil {
		return err
	}
	defer os.RemoveAll(partial)
	made := filepath.Join(partial, Go)
	if err := os.Symlink(root, made); err != nil {
		if err := os.CopyFS(made, os.DirFS(root)); err != nil {
			return err
		}
	}
	// A link whose Go is gone from the module cache.
	if at, err := os.Lstat(own); err == nil && at.Mode()&os.ModeSymlink != 0 {
		if err := os.Remove(own); err != nil {
			return err
		}
	}
	if err := os.Rename(made, own); err != nil {
		if _, there := os.Stat(filepath.Join(own, "VERSION")); there != nil {
			return err
		}
	}
	return nil
}

// made names what the toolchain is made from.
func (t *Toolchain) made(ctx context.Context) (string, error) {
	sum := sha256.New()
	fmt.Fprintf(sum, "%s %q %q %q %q", Go, runtimeSources, runtimeAdded, linkerSources, linkerAdded)
	if err := t.based(ctx, sum); err != nil {
		return "", err
	}
	files, err := patches.ReadDir("patches")
	if err != nil {
		return "", err
	}
	for _, file := range files {
		text, err := patches.ReadFile("patches/" + file.Name())
		if err != nil {
			return "", err
		}
		sum.Write(text)
	}
	return fmt.Sprintf("%s-%x", Go, sum.Sum(nil)[:6]), nil
}

// based writes the packages that say what the base is to sum.
func (t *Toolchain) based(ctx context.Context, sum io.Writer) error {
	dirs, err := t.output(ctx, "list", "-f", "{{.Dir}}", basePackage, baseProgram)
	if err != nil {
		return err
	}
	for dir := range strings.Lines(dirs) {
		files, err := filepath.Glob(filepath.Join(strings.TrimSpace(dir), "*.go"))
		if err != nil {
			return err
		}
		for _, file := range files {
			text, err := os.ReadFile(file)
			if err != nil {
				return err
			}
			if _, err := sum.Write(text); err != nil {
				return err
			}
		}
	}
	return nil
}

func (t *Toolchain) make(ctx context.Context, root string) error {
	if err := t.overlay(root, overlayFile, runtimeSources, runtimeAdded...); err != nil {
		return err
	}
	const linkerOverlay = "link.json"
	if err := t.overlay(root, linkerOverlay, linkerSources, linkerAdded...); err != nil {
		return err
	}
	build := t.command(ctx, "build", "-trimpath", "-overlay="+t.at(linkerOverlay), "-o", t.at(linkerFile), "cmd/link")
	build.Env = append(build.Env, "GOOS=", "GOARCH=", "GOFLAGS=")
	if err := build.Run(); err != nil {
		return fmt.Errorf("cannot build the linker: %w", err)
	}
	named, err := t.output(ctx, "list", "-deps", "-f", "{{if .Standard}}{{.ImportPath}}{{end}}", baseProgram)
	if err != nil {
		return err
	}
	// unsafe is a package of the compiler alone.
	packages := strings.ReplaceAll("\n"+named+"\n", "\nunsafe\n", "\n")
	if err := os.WriteFile(t.at(packagesFile), []byte(strings.TrimSpace(packages)), 0o600); err != nil {
		return err
	}
	partial, err := os.MkdirTemp(t.kept, "base")
	if err != nil {
		return err
	}
	defer os.RemoveAll(partial)
	base := filepath.Join(partial, baseFile)
	if err := t.link(ctx, baseProgram, filepath.Join(partial, "base.wasm"), baseToVar+"="+base); err != nil {
		return fmt.Errorf("cannot link the base: %w", err)
	}
	return os.Rename(base, t.at(baseFile))
}

// overlay writes the changed files, and what tells Go to take them, as name.
func (t *Toolchain) overlay(root, name string, changed []source, new ...added) error {
	replace := map[string]string{}
	put := func(path, text string) error {
		to := t.at(strings.ReplaceAll(path, "/", "_"))
		replace[filepath.Join(root, "src", path)] = to
		return os.WriteFile(to, []byte(text), 0o600)
	}
	for _, s := range changed {
		text, err := s.changed(root)
		if err != nil {
			return err
		}
		if err := put(s.path, text); err != nil {
			return err
		}
	}
	for _, a := range new {
		text, err := patches.ReadFile(a.patch)
		if err != nil {
			return err
		}
		if err := put(a.path, string(text)); err != nil {
			return err
		}
	}
	said, err := json.Marshal(map[string]any{"Replace": replace})
	if err != nil {
		return err
	}
	return os.WriteFile(t.at(name), said, 0o600)
}

// Build builds the main package pkg into the core module to.
func (t *Toolchain) Build(ctx context.Context, pkg, to string) error {
	return t.link(ctx, pkg, to, baseVar+"="+t.at(baseFile))
}

// Module is the path of the module that the package pkg is of.
func (t *Toolchain) Module(ctx context.Context, pkg string) (string, error) {
	return t.output(ctx, "list", "-f", "{{with .Module}}{{.Path}}{{end}}", pkg)
}

// Sources is where the module of pkg lies, and the version that it has of the module sdk: none, when
// another is in its place.
func (t *Toolchain) Sources(ctx context.Context, pkg, sdk string) (dir, version string, err error) {
	if dir, err = t.output(ctx, "list", "-f", "{{with .Module}}{{.Dir}}{{end}}", pkg); err != nil {
		return "", "", err
	}
	version, err = t.output(ctx, "list", "-m", "-f", "{{if not .Replace}}{{.Version}}{{end}}", sdk)
	return dir, version, err
}

// Standard says whether pkg is of the standard library. What an app uses of it past the base is told
// by its path, which has no dot ahead of the first slash.
func (t *Toolchain) Standard(pkg string) bool {
	first, _, _ := strings.Cut(pkg, "/")
	return !strings.Contains(first, ".")
}

// Cache is a directory for what takes long to make and may be made again.
func (t *Toolchain) Cache() string { return filepath.Join(t.cache, "wasm") }

// Shared is how many functions of an app are the standard library's, which come first.
func (t *Toolchain) Shared() (int, error) {
	base, err := os.ReadFile(t.at(baseFile))
	return bytes.Count(base, []byte("\nfunction ")), err
}

func (t *Toolchain) link(ctx context.Context, pkg, to, base string) error {
	self, err := os.Executable()
	if err != nil {
		return err
	}
	build := t.command(ctx, "build", "-trimpath", "-buildvcs=false", "-overlay="+t.at(overlayFile), "-buildmode=c-shared",
		"-toolexec="+quoted(self)+" "+LinkCommand, "-ldflags=-checklinkname=0 -s -w -buildid=", "-o", to, pkg)
	build.Env = append(build.Env, linkerVar+"="+t.at(linkerFile), packagesVar+"="+t.at(packagesFile), base)
	return build.Run()
}

// quoted is path as a flag of go that takes several words has it.
func quoted(path string) string { return `"` + path + `"` }

func (t *Toolchain) at(file string) string { return filepath.Join(t.kept, file) }

// command is go, for the machine that runs apps.
func (t *Toolchain) command(ctx context.Context, args ...string) *exec.Cmd {
	c := exec.CommandContext(ctx, t.program, args...)
	c.Env = append(t.env, "GOOS=wasip1", "GOARCH=wasm")
	c.Stdout, c.Stderr = os.Stderr, os.Stderr
	return c
}

func (t *Toolchain) output(ctx context.Context, args ...string) (string, error) {
	c := t.command(ctx, args...)
	c.Stdout = nil
	said, err := c.Output()
	if err != nil {
		return "", fmt.Errorf("go %s: %w", args[0], err)
	}
	return strings.TrimSpace(string(said)), nil
}

// StandIn runs the tool of Go that args names, the changed linker in the place of Go's.
func StandIn(args []string) error {
	if len(args) == 0 {
		return errors.New("it is go that calls this")
	}
	tool, args := args[0], args[1:]
	linker := strings.TrimSuffix(filepath.Base(tool), ".exe") == "link"
	if linker {
		tool = os.Getenv(linkerVar)
	}
	c := exec.Command(tool, args...)
	c.Stdin, c.Stderr = os.Stdin, os.Stderr
	if !linker || len(args) != 1 || args[0] != "-V=full" {
		c.Stdout = os.Stdout
		return c.Run()
	}
	// What go tells one linker from another by.
	said, err := c.Output()
	if err != nil {
		return err
	}
	_, err = io.WriteString(os.Stdout, strings.TrimSpace(string(said))+" "+filepath.Base(filepath.Dir(tool))+"\n")
	return err
}
