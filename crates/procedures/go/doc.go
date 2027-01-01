// Package oleaph is what an Oleaph app in Go is written with.
//
// An app is an ordinary program: it declares what it keeps, routes requests with [net/http] or a
// router that speaks it (chi, echo, gin), and hands the handler to [Serve].
//
//	var visits = oleaph.NewMap[string, int64]("visits")
//
//	func main() {
//		mux := http.NewServeMux()
//		mux.HandleFunc("POST /visits/{page}", func(w http.ResponseWriter, r *http.Request) {
//			fmt.Fprintln(w, oleaph.Add(visits, r.PathValue("page"), 1))
//		})
//		oleaph.Serve(mux)
//	}
//
// "go run ." answers on this machine, from a database in memory that is empty each time.
// "go tool oleaph-go build . app.wasm" builds the app that a space installs.
//
// # Data
//
// An app declares each piece of its data once, in a variable of the package, by a name and the types
// of what it holds: a [Map], [Set], [Cell], [Counter], [Journal], [Queue], [Limit] or [Volume], or a
// [Type] of its own made of those. Of picks one of many, each with a key: likes.Of(post) is the set of
// that post. There is nothing to create first, and an empty one takes no space.
//
// In "go test", all of it is in memory: see package oleaphtest.
//
// # Calls
//
// Each request is a call of its own: it runs in a fresh copy of the program as main left it, so what
// it changes in variables is gone when it ends, and what it writes to the database stays. Either all
// of a call's writes apply or none do: none, if the handler panics or answers with a status of 500 or
// more. A GET or HEAD only reads.
//
// Reads and writes return no error. The database is in the process that runs the call, so what is
// left to go wrong is the app's own mistake, such as a write in a GET: that panics with a [*Refused],
// which ends the call with a 500 and applies none of its writes.
//
// Every replica runs a call and must come to the same result, so [time.Now] is the moment of the call,
// and [math/rand/v2] and [crypto/rand] draw from a seed that is the call's. A sleep ends at once, with
// the clock moved on by as much.
//
// No call waits for anything. What takes time is sent as the call ends, and heard of in another call:
//
//   - [Task] does something later, and [Every] every so often.
//   - [Reply] takes the answers of servers and of daemons, and [Message] what a procedure of another
//     app returns.
//   - [Sockets] is told what happens on WebSockets, and [Publish] sends to those that listen.
//
// [Query] and [Update] declare what others call by name.
//
// # The rest of the space
//
// [GQL] and [SQL] ask the graph of the space, [Map.Search] its search index, and a [Bucket] is files in
// Oleaph Storage. An app says in main how it is set up ([Setup]), what changed in its data ([Migrate]) and
// how often each may ask it ([LimitRequests]).
package oleaph
