// Package build makes an Oleaph app of a Go program: it links it as every app is linked, runs its main,
// and keeps it as it stands then, so that no call waits for what main did.
package build

import (
	"context"
	"embed"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"

	"github.com/tetratelabs/wazero"
	"github.com/tetratelabs/wazero/imports/wasi_snapshot_preview1"

	"github.com/perforate-org/oleaph-go/internal/toolchain"
)

// kept is what build.sh, beside go.mod, puts there: the piece of the build that is written in Rust, and
// the WIT of apps.
//
//go:embed kept
var kept embed.FS

// The files that the steps of a build hand on, in a directory of their own.
const (
	coreFile         = "core.wasm"
	instrumentedFile = "instrumented.wasm"
	memoryFile       = "memory"
	globalsFile      = "globals"
	appFile          = "app.wasm"
	witDir           = "wit"
)

// App builds the main package pkg into the app to.
func App(ctx context.Context, pkg, to string) error {
	dir, err := os.MkdirTemp("", "oleaph-go")
	if err != nil {
		return err
	}
	defer os.RemoveAll(dir)
	tools, err := toolchain.Ready(ctx)
	if err != nil {
		return err
	}
	module, err := tools.Module(ctx, pkg)
	if err != nil {
		return err
	}
	if err := tools.Build(ctx, pkg, filepath.Join(dir, coreFile)); err != nil {
		return err
	}
	shared, err := tools.Shared()
	if err != nil {
		return err
	}
	p, err := newPiece(ctx, dir, tools.Cache())
	if err != nil {
		return err
	}
	defer p.close(ctx)
	if err := p.run(ctx, "instrument", coreFile, instrumentedFile); err != nil {
		return err
	}
	room, err := start(ctx, dir, drawing{module: module, standard: tools.Standard})
	if err != nil {
		return err
	}
	if err := p.run(ctx, "finish", coreFile, memoryFile, globalsFile, strconv.FormatUint(uint64(room), 10), strconv.Itoa(shared), witDir, appFile); err != nil {
		return err
	}
	app, err := os.ReadFile(filepath.Join(dir, appFile))
	if err != nil {
		return err
	}
	return os.WriteFile(to, app, 0o644)
}

// piece is the Rust piece of the build, which reads and writes the files in one directory.
type piece struct {
	runtime wazero.Runtime
	code    wazero.CompiledModule
	dir     string
}

func newPiece(ctx context.Context, dir, cached string) (*piece, error) {
	wit, err := fs.Sub(kept, "kept/wit")
	if err != nil {
		return nil, err
	}
	if err := os.CopyFS(filepath.Join(dir, witDir), wit); err != nil {
		return nil, err
	}
	wasm, err := kept.ReadFile("kept/piece.wasm")
	if err != nil {
		return nil, err
	}
	cache, err := wazero.NewCompilationCacheWithDir(cached)
	if err != nil {
		return nil, err
	}
	p := &piece{runtime: wazero.NewRuntimeWithConfig(ctx, wazero.NewRuntimeConfig().WithCompilationCache(cache)), dir: dir}
	if _, err := wasi_snapshot_preview1.Instantiate(ctx, p.runtime); err != nil {
		p.close(ctx)
		return nil, err
	}
	if p.code, err = p.runtime.CompileModule(ctx, wasm); err != nil {
		p.close(ctx)
		return nil, err
	}
	return p, nil
}

func (p *piece) close(ctx context.Context) { _ = p.runtime.Close(ctx) }

func (p *piece) run(ctx context.Context, args ...string) error {
	config := wazero.NewModuleConfig().WithName("").WithArgs(append([]string{"piece"}, args...)...).
		WithStderr(os.Stderr).WithFSConfig(wazero.NewFSConfig().WithDirMount(p.dir, "/"))
	ran, err := p.runtime.InstantiateModule(ctx, p.code, config)
	if ran != nil {
		_ = ran.Close(ctx)
	}
	if err != nil {
		return fmt.Errorf("cannot %s the app: %w", args[0], err)
	}
	return nil
}
