package build

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/tetratelabs/wazero"
	"github.com/tetratelabs/wazero/api"
	"github.com/tetratelabs/wazero/imports/wasi_snapshot_preview1"
)

// What the package oleaph exports for the build.
const (
	initExport = "oleaph_init"
	roomExport = "oleaph_room"
)

// The names that wizer exports the state of an app by.
const (
	memoryExport = "__wizer_memory_0"
	globalExport = "__wizer_global_"
)

// start runs the app until its main has ended, and leaves its memory and globals in dir. It says where
// in the memory the app keeps room for the adapter of WASI.
func start(ctx context.Context, dir string, draws drawing) (uint32, error) {
	wasm, err := os.ReadFile(filepath.Join(dir, instrumentedFile))
	if err != nil {
		return 0, err
	}
	// It runs once: to compile it would take longer.
	runtime := wazero.NewRuntimeWithConfig(ctx, wazero.NewRuntimeConfigInterpreter())
	defer runtime.Close(ctx)
	code, err := runtime.CompileModule(ctx, wasm)
	if err != nil {
		return 0, err
	}
	if err := hosts(ctx, runtime, code); err != nil {
		return 0, err
	}
	said := &saying{draws: draws}
	config := wazero.NewModuleConfig().WithStartFunctions("_initialize").WithStdout(os.Stderr).WithStderr(said).
		WithRandSource(zeroes{}).
		// The clock stands still, at the start of 1970, so that the same source builds the same app.
		WithNanotime(func() int64 { return 1 }, 1).WithWalltime(func() (int64, int32) { return 0, 1 }, 1)
	app, err := runtime.InstantiateModule(ctx, code, config)
	if err != nil {
		return 0, failed(said, err)
	}
	if _, err := app.ExportedFunction(initExport).Call(ctx); err != nil {
		return 0, failed(said, err)
	}
	if said.own != "" {
		return 0, fmt.Errorf("%s draws from crypto/rand before there is a call: what it gets is the same in every copy of the app and no secret. Draw it in a handler", said.own)
	}
	room, err := app.ExportedFunction(roomExport).Call(ctx)
	if err != nil {
		return 0, err
	}
	return uint32(room[0]), state(dir, app)
}

// state writes the memory and the globals of app to dir.
func state(dir string, app api.Module) error {
	memory := app.ExportedMemory(memoryExport)
	held, ok := memory.Read(0, memory.Size())
	if !ok {
		return errors.New("the memory of the app cannot be read")
	}
	if err := os.WriteFile(filepath.Join(dir, memoryFile), held, 0o600); err != nil {
		return err
	}
	var globals strings.Builder
	for i := 0; ; i++ {
		name := fmt.Sprint(globalExport, i)
		global := app.ExportedGlobal(name)
		if global == nil {
			break
		}
		fmt.Fprintln(&globals, name, global.Get())
	}
	return os.WriteFile(filepath.Join(dir, globalsFile), []byte(globals.String()), 0o600)
}

// insecureSeed is what the runtime of Go seeds itself with.
const insecureSeed = "insecure-seed"

// hosts gives the app what it imports: WASI, one seed for all apps, and nothing of what a call has.
func hosts(ctx context.Context, runtime wazero.Runtime, code wazero.CompiledModule) error {
	const wasi = wasi_snapshot_preview1.ModuleName
	modules := map[string]wazero.HostModuleBuilder{wasi: runtime.NewHostModuleBuilder(wasi)}
	wasi_snapshot_preview1.NewFunctionExporter().ExportFunctions(modules[wasi])
	for _, imported := range code.ImportedFunctions() {
		module, name, _ := imported.Import()
		if module == wasi && !strings.HasPrefix(name, "adapter_") {
			continue
		}
		if modules[module] == nil {
			modules[module] = runtime.NewHostModuleBuilder(module)
		}
		answer := func(_ context.Context, app api.Module, stack []uint64) {
			if name != insecureSeed {
				panic(fmt.Errorf("the app asks for %s of %s before there is a call: read and write in a handler", name, module))
			}
			app.Memory().Write(uint32(stack[0]), []byte("oleaph-go builds"))
		}
		modules[module].NewFunctionBuilder().
			WithGoModuleFunction(api.GoModuleFunc(answer), imported.ParamTypes(), imported.ResultTypes()).Export(name)
	}
	for _, module := range modules {
		if _, err := module.Instantiate(ctx); err != nil {
			return err
		}
	}
	return nil
}

// failed is why main did not end.
func failed(said *saying, err error) error {
	if said.any {
		// The app has said it, by a panic or a log.
		return errors.New("the app failed as it was built")
	}
	// What follows is a trace of functions that have no names.
	why, _, _ := strings.Cut(err.Error(), "\nwasm stack trace:")
	return fmt.Errorf("the app failed as it was built: %s", why)
}

type zeroes struct{}

func (zeroes) Read(b []byte) (int, error) {
	clear(b)
	return len(b), nil
}
