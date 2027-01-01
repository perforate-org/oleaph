// Command renew has this module build apps with the version of Go that mends the one it builds them with,
// if that has flaws that are known. It says which, for whoever reads the change. In the directory of
// go.mod:
//
//	go run ./internal/toolchain/renew
//
// The CI of Oleaph runs it every day.
package main

import (
	"context"
	"fmt"
	"os"

	"github.com/perforate-org/oleaph-go/internal/advisories"
	"github.com/perforate-org/oleaph-go/internal/toolchain"
)

func main() {
	if err := renew(context.Background()); err != nil {
		fmt.Fprintln(os.Stderr, "renew:", err)
		os.Exit(1)
	}
}

func renew(ctx context.Context) error {
	flaws, err := advisories.Of(ctx, advisories.Source, toolchain.Go)
	if err != nil || len(flaws) == 0 {
		return err
	}
	for _, flaw := range flaws {
		fmt.Printf("- [%s](https://pkg.go.dev/vuln/%[1]s): %s\n", flaw.ID, flaw.Summary)
	}
	fix := advisories.Fix(flaws)
	if fix == "" {
		return fmt.Errorf("the line of %s has no version without these flaws", toolchain.Go)
	}
	fmt.Printf("\nApps in Go are built with %s in place of %s.\n", fix, toolchain.Go)
	return toolchain.Renew(ctx, ".", fix)
}
