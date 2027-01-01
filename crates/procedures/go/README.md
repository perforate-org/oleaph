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
go tool oleaph-go build . dist/oleaph  # the app, for `oleaph deploy`
go tool oleaph-go build . app.wasm     # the app alone, for `oleaph apps install`
```

`go run` keeps WebSockets, runs tasks and jobs, and sends requests too. Other apps and daemons are not
there: whoever asks them is told `oleaph.ErrRefused`.

It is not published yet. Until then, build it once and point your module at it:

```sh
crates/procedures/go/build.sh          # needs Rust with the targets wasm32-wasip1 and wasm32-unknown-unknown, wasm-tools, and Go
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
`oleaphtest.Handler(mux)` answers as `mux` does in a space. `oleaphtest.Outside{HTTP: …}.Settle()`
does what the calls have sent and set, once it is due, with the test in the place of all servers.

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

## Later, and every so often

```go
var remind = oleaph.NewTask("remind", func(r Reminder) { mail(r) })
var sweeping = oleaph.Every("sweep", time.Minute, func(due time.Time) { sweep() })

remind.After(time.Hour, Reminder{Of: "milk"}) // or remind.At(moment, …)
sweeping.Start()                              // until sweeping.Stop()
```

Both are writes: a call that fails has set nothing. A task runs once and a job once in each period,
each in a call of its own, whatever machine dies meanwhile. One that panics is not run again, and a
job goes on with its next period. What is set outlives a new version of the app, so keep the names.

## Asking others

While an app answers a request, it may call other servers with `net/http` and
[await the answer](../../../docs/apps.md#await-the-answer), where the space lets its apps. Write
before you pay:

```go
seats.Put(seat, name) // others who want this seat now wait
paid, err := http.Post("https://pay.example/charges", "application/json", order)
```

A task, a job or an app of a `bft` space cannot wait so. There, and where no payment may be lost track
of, a request is sent once the call applies, and its answer comes in another call, to a reply that
the app declares.

```go
var paid = oleaph.NewReply("paid", func(o Order, res *http.Response, err error) {
    if errors.Is(err, oleaph.ErrTimedOut) { … }
})

req, _ := http.NewRequest("POST", "https://pay.example/charges", body)
paid.Send(req, order) // order is handed back with the answer
```

- `paid.Send` sends the request, to be [answered in another call](../../../docs/apps.md#take-the-answer-in-another-call).
- `paid.AskDaemon("mailer", req, order)` asks the program of a
  [daemon](../../../docs/apps.md#ask-a-daemon). `oleaph.AskDaemon("mailer", req)` needs no answer.
- `oleaph.NewMessage` calls a procedure of another app of the space, and takes what it returns.

## Procedures

What other apps, `oleaph call` and assistants may call by name is declared in `main`:

```go
type StockOf struct {
    Item string `json:"item" doc:"the item's name"`
}

oleaph.Query("stock", "How many of an item are left", func(of StockOf) (int, error) {
    left, _ := stock.Get(of.Item)
    return left, nil
})
```

`Update` declares one that may write. The fields are the arguments, in their order. One that is a
pointer may be left out. An error fails the call, whose writes then do not apply.

`who, ok := oleaph.Caller()` is who [signed](../../../docs/apps.md#who-calls) the call, and
`oleaph.CallerDaemon()` the daemon that made it.

## WebSockets

```go
http.Handle("POST /room", oleaph.Sockets{
    Open: func(s *oleaph.Socket, _ *http.Request) bool {
        s.Subscribe("room")
        s.Send("welcome")
        return true
    },
    Text: func(_ *oleaph.Socket, message string) { oleaph.Publish("room", message) },
})
```

The nodes keep the connections. What happens on one is a `POST` to the path that it was opened at: a
call of its own, which may write. So what a connection needs between messages goes in a map, by
`s.ID()`. `oleaph.Publish` reaches all who listen on a channel, on every node, from any call that
writes. A message gets there at most once: what must not be lost is written too.

## Pages that nodes keep

```go
oleaph.Cache(w, oleaph.Caching{}) // in a GET, before the page is written
```

A node serves the page again without a call of the app until anything changes that the call read.
Give it a `MaxAge` too if it shows the time. With `Tags: []string{"item:" + id}` it is drawn anew
only after `oleaph.Invalidate("item:" + id)`, which suits a page that reads much which it does not
show.

A node has the page drawn from a request without the visitor's cookies and headers, so none is shown
to another visitor, and keeps none that sets a cookie.

## JSON

Write it with `encoding/json`, `encoding/json/v2` or a router's own functions, as anywhere. An app is
built with the same packages, changed to read and write a value by the layout of its type, which the
build works out. So reading a megabyte into a slice of structs takes about 40% of the fuel that it
takes otherwise, with the same outcome and the same errors. That is for a whole value with the usual
options, read into a variable that is zero. What is rarer, such as a type that streams itself with
`MarshalJSONTo`, goes the way of Go.

## The graph, in GQL and SQL

```go
type Person struct {
    Name string
    Age  *int // NULL is nil
}

people, err := oleaph.GQL[Person](
    "MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name, p.age AS age",
    oleaph.Params{"age": 30},
)
names, err := oleaph.SQL[string]("SELECT name FROM person WHERE age > $1", 30)
```

The space grants the app its graph, with `read-graph` or `write-graph`. A row is a struct, whose fields
are the columns by name, or the type of the only column. In a call that writes, a query may change the
graph, and that applies with the call's other writes. `oleaph.ForCaller.GQL` sees only what whoever
[signed](../../../docs/apps.md#who-calls) the call [may see](../../../docs/queries.md#permissions).

Unlike the reads of a map, these return an `error`, an `*oleaph.GraphError`: whether there is an
answer depends on the data. `errors.Is(err, oleaph.ErrAlreadyExists)` tells one from another.

An app that asks the graph carries the engine that answers. It adds 13 MB, which a node keeps once
for all such apps.

## Search

```go
for _, hit := range notes.Search("green tea", 20) { … } // hit.Key, hit.Text
```

It finds passages of the values of a map, the best first, by their words and what they mean. It is for
calls that only read, in a space that is [searchable](../../../docs/search.md).

## Files

```go
var covers = oleaph.NewBucket("covers") // granted with write:objects/

covers.Create()                                    // in the setup
covers.Put("tea.png", oleaph.Upload{Body: image, ContentType: "image/png"})
covers.Vouch(id, oleaph.Voucher{Prefix: "u/ann/", Access: oleaph.ToWrite, Until: soon})
```

A bucket is files in [Oleaph Storage](../../../docs/storage.md). A call puts and reads files of up to
16 KiB. For larger ones it vouches for a page, which then puts or reads them itself, and
`covers.Open(key, until)` lets anyone read one.

## Signing people in

```go
word := oleaph.Word{Audience: "9", Person: person, Key: key, Until: time.Now().Add(time.Hour)}
id := word.Give()
id.Withdraw() // as they sign out, or lose the device
```

An app can [sign people in](../../../docs/apps.md#have-one-app-sign-people-in) for the apps of other
spaces. Once it knows who someone is, it gives its word that a key of their browser speaks for them.
`Person` is a number that it draws at random for that person and that space.

## Setup, changes of the data, and limits

`main` also says how the app is [set up](../../../docs/apps.md#set-an-app-up-once) (`oleaph.Setup`),
what [changed in its data](../../../docs/apps.md#change-the-data-an-app-keeps) (`oleaph.Migrate`),
and [how often each may ask it](../../../docs/apps.md#limit-how-often-each-may-ask)
(`oleaph.LimitRequests`, `oleaph.LimitFuel`).

A test writes data as an older version did, and has it migrated:

```go
oleaphtest.Before(2, func() { customers.Put("ann", Customer{Name: "Ann Lee"}) })
oleaphtest.Migrate(t)
```

## In `go run` and `go test`

Buckets are in memory, and a search finds the values that have a word of the query as it is written.
There is no graph: a query returns an error.

## Building

`oleaph-go` links every app with Go 1.27.5, which it fetches if need be, whatever version is
installed. It changes the linker so that the standard library comes first and at the same addresses
in every app: a node compiles and keeps it once for all of them. An app of the standard library
alone is some 21 MB, and one with gin 46 MB. A space takes apps of up to
[64 MiB](../../../docs/apps.md#limits).

To work on this package itself:

- `build.sh` makes what `oleaph-go` carries, in `internal/build/kept`.
- `bind.sh` writes `internal/db` anew after a change of `crates/procedures/wasm/wit/db.wit`
  or `wit/db-world.wit`.
- `go run ./internal/toolchain/renew` has apps built with the version of Go that fixes the flaws of
  the one named there, if there is one. CI does so each day, and opens a pull request.
- `internal/toolchain/patches` has what is changed in Go, for the version that `internal/toolchain`
  names.
