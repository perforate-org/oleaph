// Command oleaph-go builds Oleaph apps that are written in Go.
//
//	go tool oleaph-go build . dist/oleaph
package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"os/signal"

	"github.com/perforate-org/oleaph-go/internal/build"
	"github.com/perforate-org/oleaph-go/internal/toolchain"
)

const usage = `usage: go tool oleaph-go build <package> <folder or app.wasm>

Builds the main package into an app: the folder is for "oleaph deploy", the file for "oleaph apps install".`

func main() {
	args := os.Args[1:]
	if len(args) > 0 && args[0] == toolchain.LinkCommand {
		end(toolchain.StandIn(args[1:]))
	}
	if len(args) != 3 || args[0] != "build" {
		fmt.Fprintln(os.Stderr, usage)
		os.Exit(2)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	end(build.App(ctx, args[1], args[2]))
}

func end(err error) {
	// What go or its tools have said is not said again.
	if failed, ok := errors.AsType[*exec.ExitError](err); ok {
		os.Exit(max(1, failed.ExitCode()))
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "oleaph-go:", err)
		os.Exit(1)
	}
	os.Exit(0)
}
