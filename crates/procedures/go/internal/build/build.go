// Package build makes an Oleaph app of a Go program: it links it as every app is linked, runs its main,
// and keeps it as it stands then, so that no call waits for what main did.
package build

import (
	"bytes"
	"context"
	"embed"
	"encoding/binary"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/tetratelabs/wazero"
	"github.com/tetratelabs/wazero/imports/wasi_snapshot_preview1"

	"github.com/perforate-org/oleaph-go/internal/toolchain"
)

// kept is what build.sh, beside go.mod, puts there: the piece of the build that is written in Rust, the
// engine that answers GQL and SQL, and the WIT of apps.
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

// App builds the main package pkg into the app to: a file whose name ends in .wasm, or else the folder
// that "oleaph deploy" takes.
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
	core, err := os.ReadFile(filepath.Join(dir, coreFile))
	if err != nil {
		return err
	}
	if bytes.Contains(core, []byte(asksGraph)) {
		engine, err := kept.ReadFile("kept/engine.wasm")
		if err != nil {
			return err
		}
		app = withSection(app, engineSection, engine)
	}
	at, version, err := tools.Sources(ctx, pkg, sdk)
	if err != nil {
		return err
	}
	if app, err = tell(ctx, app, at, version); err != nil {
		return err
	}
	return leave(to, app)
}

// manifest is what a folder says of an app without files: oleaph_deploy::Built reads it.
const manifest = `{"format": 1}` + "\n"

// leave writes app to the file to, or to a folder with its manifest.
func leave(to string, app []byte) error {
	if strings.HasSuffix(to, ".wasm") {
		return os.WriteFile(to, app, 0o644)
	}
	if err := os.MkdirAll(to, 0o755); err != nil {
		return err
	}
	if err := os.WriteFile(filepath.Join(to, "app.json"), []byte(manifest), 0o644); err != nil {
		return err
	}
	return os.WriteFile(filepath.Join(to, "app.wasm"), app, 0o644)
}

// asksGraph is what the program of an app holds that asks the graph: graph.go, beside go.mod, has it.
const asksGraph = "oleaph: this app asks the graph"

// engineSection is the custom section of an app that holds what answers GQL and SQL: `oleaph-wasm` reads
// it (`components::carried`).
const engineSection = "oleaph:gql"

// withSection is the component app with a custom section at its end.
func withSection(app []byte, name string, held []byte) []byte {
	named := append(binary.AppendUvarint(nil, uint64(len(name))), name...)
	const custom = 0
	app = binary.AppendUvarint(append(app, custom), uint64(len(named)+len(held)))
	return append(append(app, named...), held...)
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
