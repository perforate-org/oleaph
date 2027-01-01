# oleaph-go

Oleaph Apps in Go: an ordinary program on `net/http`, or on a router that speaks it, such as chi,
echo and gin, built into a Wasm component with the standard Go toolchain.

```go
package main

import (
    "fmt"
    "net/http"

    "github.com/perforate-org/oleaph-go"
)

var visits = oleaph.NewMap[string, int64]("visits")

func main() {
    http.HandleFunc("GET /visits/{page}", func(w http.ResponseWriter, r *http.Request) {
        count, _ := visits.Get(r.PathValue("page"))
        fmt.Fprintln(w, count)
    })
    http.HandleFunc("POST /visits/{page}", func(w http.ResponseWriter, r *http.Request) {
        fmt.Fprintln(w, oleaph.Add(visits, r.PathValue("page"), 1))
    })
    oleaph.Serve(http.DefaultServeMux)
}
```

```sh
go run .                               # at http://localhost:3000, with an empty database in memory
go tool oleaph-go build . app.wasm     # the app that a space installs
```

It is not published yet. Until then, build it once and point your module at it:

```sh
crates/procedures/go/build.sh          # needs Rust with the target wasm32-wasip1, and Go
go mod edit -replace github.com/perforate-org/oleaph-go=<oleaph>/crates/procedures/go
go get -tool github.com/perforate-org/oleaph-go/cmd/oleaph-go
go mod tidy
```

## Data

[What an app keeps](../../../docs/app-data.md) has an example of each type in Go: `Map`, `Set`,
`Cell`, `Counter`, `Journal`, `Queue`, `Limit`, `Volume`, and types of your own. Declare each in a
variable of the package. The build fails if the app cannot keep its keys or values.

A map has these methods:

| Method | What it does |
| --- | --- |
| `m.Get(key)` | the value, and whether there is one |
| `m.Put(key, value)` | sets it, with `oleaph.ExpiresIn(time.Hour)` for so long |
| `m.Delete(key)` | removes it, and says whether it was there |
| `m.All()`, `m.Backward()` | every entry in the order of the keys, or against it, for `range` |
| `m.From(key)`, `m.Before(key)` | those from a key on, or those before it, the last first |
| `m.Under(first)` | the entries whose key, a struct, begins with this field |
| `m.Clear()`, `m.ClearUnder(first)` | removes all, or those, and returns how many there were |
| `m.InPlot(plot)` | the map in a plot: all that lies in one plot lies on one shard |
| `oleaph.Add(m, key, by)` | adds to an integer, from zero, and returns the sum |

A key is a string, an integer, a bool, a `[]byte` or a struct of those. A value is any of them, or
whatever `encoding/json/v2` takes. They are laid out as in every other language
(`crates/access/data/tests/layout.json` has the bytes that all check), so an app in Go, one in
JavaScript and a client read each other's maps.

Reads and writes return no `error`. The database is in the process that runs the call, so what can
go wrong is a mistake of the app, such as a write in a `GET`: that panics with an `*oleaph.Refused`.

In a test, `oleaphtest.Empty(t)` begins with an empty database in memory, and
`oleaphtest.Handler(mux)` answers as `mux` does in a space.

## Calls

- Each request runs in a fresh copy of the program as `main` left it. What it changes in variables is
  gone when it ends, and what it writes to the database stays.
- All of a call's writes apply, or none: none if the handler panics or answers a status of 500 or
  more. A `GET` or `HEAD` only reads.
- Every replica runs the call and must come to the same result. So `time.Now` is the moment of the
  call, and `math/rand`, `crypto/rand` and the order of a map follow from the call. `time.Sleep` ends
  at once, with the clock moved on.
- `main` runs once, when the app is built. What it draws at random would be the same in every copy,
  so the build fails if the app draws from `crypto/rand` there, and warns if a package does.
- No goroutine outlives its call.

Not there yet: procedures, timers, calls to other hosts, WebSocket, GQL and SQL.

## Building

`oleaph-go` links every app with Go 1.27.5, which it fetches if need be, whatever version is
installed. It changes the linker so that the standard library comes first and at the same addresses
in every app: a node compiles and keeps it once for all of them. An app of the standard library
alone is some 21 MB, and one with gin 46 MB. A space takes apps of up to
[64 MiB](../../../docs/apps.md#limits).

To work on this package itself:

- `build.sh` makes what `oleaph-go` carries, in `internal/build/kept`.
- `bind.sh` writes `internal/db` anew after a change of `crates/procedures/wasm/wit/db.wit`.
- `internal/toolchain/patches` has what is changed in Go, for the version that `internal/toolchain`
  names.
