package build

import (
	"bytes"
	"fmt"
	"os"
	"strings"
)

// drawing tells whose code draws from crypto/rand as an app is built. What is drawn then is no secret:
// it is in the app, the same in every copy.
type drawing struct {
	// module is the path of the app's module.
	module string
	// standard says whether a package is of the standard library.
	standard func(pkg string) bool
}

// by is the package that draws, given the functions under way, the innermost first: the first that is
// not of the standard library. own says that it is the app's.
func (d drawing) by(functions []string) (pkg string, own bool) {
	for _, function := range functions {
		pkg := packageOf(function)
		if pkg == "main" || pkg == d.module || strings.HasPrefix(pkg, d.module+"/") {
			return pkg, true
		}
		if !d.standard(pkg) {
			return pkg, false
		}
	}
	return "the standard library", false
}

// packageOf is the path of the package that function is of, as the runtime names it.
func packageOf(function string) string {
	// The arguments of a generic function are types, which have paths too.
	function, _, _ = strings.Cut(function, "[")
	last := strings.LastIndexByte(function, '/') + 1
	name, _, _ := strings.Cut(function[last:], ".")
	// The runtime escapes the dots in the last part of a path.
	return function[:last] + strings.ReplaceAll(name, "%2e", ".")
}

// drawn is what the changed runtime begins a line with that says who draws.
const drawn = "oleaph-draws "

// saying passes on what an app says as it is built, but for who draws, which it notes.
type saying struct {
	draws drawing
	line  []byte
	told  map[string]bool
	// own is the package of the app that draws, if one does.
	own string
	// any says that the app itself has said something.
	any bool
}

func (s *saying) Write(b []byte) (int, error) {
	s.line = append(s.line, b...)
	for {
		end := bytes.IndexByte(s.line, '\n')
		if end < 0 {
			return len(b), nil
		}
		line := string(s.line[:end])
		s.line = s.line[end+1:]
		functions, draws := strings.CutPrefix(line, drawn)
		if !draws {
			s.any = true
			fmt.Fprintln(os.Stderr, line)
			continue
		}
		s.note(strings.Fields(functions))
	}
}

func (s *saying) note(functions []string) {
	pkg, own := s.draws.by(functions)
	if own {
		s.own = pkg
		return
	}
	if s.told[pkg] {
		return
	}
	if s.told == nil {
		s.told = map[string]bool{}
	}
	s.told[pkg] = true
	fmt.Fprintf(os.Stderr, "oleaph-go: warning: %s draws from crypto/rand before there is a call: what it gets is the same in every copy of the app and no secret\n", pkg)
}
