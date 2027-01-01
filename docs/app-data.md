# What an app keeps

An [app](apps.md) keeps its data in the database it runs in. It declares each piece once, with a
name and the types of what it holds, and reads and writes it like a collection of its language.

| Type | Holds | For example |
| --- | --- | --- |
| [`Map`](#map) | values by key, in key order | users by id |
| [`Set`](#set) | things, each once and in order | who liked a post |
| [`Cell`](#cell) | one value | settings, or a counter |
| [`Journal`](#journal) | records, only ever added, each with a number | the messages of a room |
| [`Queue`](#queue) | values in line: first in, first out | who waits for a match |
| [`Limit`](#limit) | how often something may be done | comments of one user |
| [`Volume`](#volume) | bytes you lay out yourself | the file of a library |
| [your own](#a-type-of-your-own) | what you build of these | a ranking |
| [`Cache`](#cache) | what a function that reads comes to, in memory | the ten best of a game |
| [graph](queries.md) | nodes, edges and their properties | who follows whom |

Everything a call writes applies together, or not at all when it fails.

The same data can be used from JavaScript, Rust and Go: all lay it out in the same bytes.
In JavaScript, import from `@oleaph/app`. In Go, import
[`github.com/perforate-org/oleaph-go`](../crates/procedures/go). In Rust, use the crate
[`oleaph-procedure`](../crates/procedures/guest), where `update` is `call.update()` in a procedure
and `handling()` in an HTTP handler.

## Map

```ts
const users = defineMap("users", t.text, t.json<User>());

db.put(users, "ann", { name: "Ann" });
db.get(users, "ann"); // { name: "Ann" }
db.range(users, { gte: "a", lt: "b", limit: 20 });
db.delete(users, "ann");
```

```rust
let users = Map::<String, User>::named("users");

update.put(&users, &id, &user)?;
update.get(&users, &id)?;
update.range(&users, &("a".to_owned().."b".to_owned()), 20)?;
update.remove(&users, &id)?;
```

```go
var users = oleaph.NewMap[string, User]("users")

users.Put("ann", User{Name: "Ann"})
user, ok := users.Get("ann")
for id, user := range users.From("a") {
    // … in order, until you break
}
users.Delete("ann")
```

`t.json<User>()` takes what it reads to be a `User`. `t.json(schema)` checks it against a schema of
Zod, Valibot, ArkType or another library of [Standard Schema](https://standardschema.dev): what the
schema refuses is neither written nor read.

In Rust, a struct can be a value once it implements
[`Value`](../crates/access/data/src/value.rs), which says its bytes.

In Go, a struct is a value as `encoding/json/v2` writes it, and a struct of simple fields can be a
key. Reads and writes return no `error`: what can go wrong is a mistake of the app, such as a write
in a `GET`, and that ends the call.

A map is sorted by its keys, so it also gives its two ends and clears a part of itself:

| JavaScript | Rust | Does |
| --- | --- | --- |
| `db.first(map)`, `db.last(map)` | `first`, `last` | reads the first or last entry |
| `db.popFirst(map)`, `db.popLast(map)` | `pop_first`, `pop_last` | removes it, and returns it |
| `db.deleteRange(map, { prefix: [room] })` | `remove_range(&map, &bounds, limit)` | removes a range, and returns how many entries there were |

In Go, `for … range` with `All`, `Backward`, `From`, `Before` and `Under` reads from either end or
from the middle, a few entries at a time. `Clear` and `ClearUnder` remove a part.

A call has a [limit](apps.md#limits) on how much it does. Give `deleteRange` a `limit` where there
may be many thousands of entries, and call again until it returns less than that.

### Many entries at once in JavaScript

`getMany` and `putMany` do in one step what `get` and `put` would do once for each entry. For a
thousand entries they take about half the time:

```ts
db.putMany(users, [["ann", { name: "Ann" }], ["bob", { name: "Bob" }]]);
db.getMany(users, ["ann", "cat"]); // [{ name: "Ann" }, undefined]
```

In Rust and Go, a loop is as fast.

### Values that expire

```ts
db.put(sessions, id, user, { expiresIn: 30 * 60_000 }); // half an hour
```

```rust
update.put_expiring(&sessions, &id, &user, Duration::from_secs(30 * 60))?;
```

```go
sessions.Put(id, user, oleaph.ExpiresIn(30*time.Minute))
```

After that time the key holds nothing, and the database frees the space.

## Set

```ts
const likes = defineSet("likes", t.text);

likes.of(post).add(user); // true if they did not like it before
likes.of(post).has(user);
likes.of(post).delete(user);
likes.of(post).range({ limit: 20 });
```

```rust
let likes = Set::<String>::named("likes");

likes.of(&post).insert(update, &user)?;
likes.of(&post).contains(update, &user)?;
likes.of(&post).remove(update, &user)?;
likes.of(&post).range(update, &.., 20)?;
```

```go
var likes = oleaph.NewSet[string]("likes")

likes.Of(post).Add(user) // true if they did not like it before
likes.Of(post).Has(user)
likes.Of(post).Delete(user)
for user := range likes.Of(post).All() {
}
```

`of` picks one of many: here, each post has a set of its own. The key may be text, an integer or
bytes, or several of them (`of(year, month)`, `of(&(year, month))` in Rust, `Of(year).Of(month)` in
Go). There is nothing to
create first, and an empty one takes no space.

## Cell

```ts
const settings = defineCell("settings", t.json<Settings>());
const views = defineCell("views", t.i64);

settings.set({ theme: "dark" });
settings.get();
views.of(page).add(1n); // the sum
```

```rust
let settings = Cell::<Settings>::named("settings");
let views = Cell::<i64>::named("views");

settings.set(update, &Settings { theme: Theme::Dark })?;
settings.get(update)?;
views.of(&page).add(update, 1)?;
```

```go
var (
    settings = oleaph.NewCell[Settings]("settings")
    views    = oleaph.NewCounter("views") // a cell of an int64
)

settings.Set(Settings{Theme: "dark"})
now, ok := settings.Get()
views.Of(page).Add(1) // the sum
```

Each `set` writes the whole value, so keep it small, 64 KiB at most as a guide. Put a long list in
a map, one entry for each item.

When a new version of the app keeps its values in another format, for example `Settings` with one
more field, a [migration](apps.md#change-the-data-an-app-keeps) changes those that are there. The same
goes for what a map, a journal, a queue or a volume holds.

## Journal

A journal holds what happened, in order: the messages of a room, the versions of a note, or who
changed what.

```ts
const messages = defineJournal("messages", t.json<Message>(), { maxLength: 10_000 });

const number = messages.of(room).append(message); // 0, 1, 2, …
messages.of(room).get(number);
messages.of(room).last(50); // [[number, message], …], oldest first
messages.of(room).range({ gt: seen, limit: 100 }); // what came after number `seen`
```

```rust
let messages = Journal::<Message>::named("messages").max_len(10_000);

let number = messages.of(&room).append(update, &message)?;
messages.of(&room).get(update, number)?;
messages.of(&room).last(update, 50)?;
messages.of(&room).range(update, &(seen + 1..), 100)?;
```

```go
var messages = oleaph.NewJournal[Message]("messages", oleaph.MaxLength(10_000))

number := messages.Of(room).Append(message)
message, ok := messages.Of(room).Get(number)
for number, message := range messages.Of(room).Last(50) {
}
for number, message := range messages.Of(room).From(seen + 1) {
}
```

- The first record is number 0. A number is never used again, so a reader that saw number 120 goes
  on from 121, whatever was removed since.
- A record cannot be changed or removed by itself. Where that is needed, use a map.
- It keeps every record, or the last `maxLength` (`max_len`), or each for `maxAge` milliseconds
  (`max_age`, a `Duration`). `clear` removes them all, and
  `delete` (`remove`) the numbers too, so that nothing is left.
- To add many, `appendMany` (`extend` in Rust, `Append` of them all in Go) is much faster than
  `append` for each.

## Queue

```ts
const waiting = defineQueue("waiting", t.text);

waiting.of(game).push(player);
if (waiting.of(game).length >= 2) {
  start(waiting.of(game).popMany(2)); // the two who waited longest
}
```

```rust
let waiting = Queue::<String>::named("waiting").of(&game);

waiting.push(update, &player)?;
if waiting.len(update)? >= 2 {
    start(waiting.pop_many(update, 2)?);
}
```

```go
var waiting = oleaph.NewQueue[string]("waiting")

waiting.Of(game).Push(player)
if waiting.Of(game).Len() >= 2 {
    start(waiting.Of(game).PopN(2))
}
```

`peek` returns the first value and leaves it there, `pop` takes it, and `clear` empties the queue.
`pushMany` (`extend` in Rust, `Push` of them all in Go) adds many at once.

Values leave in the order they came. For the most urgent first, or to take one out of the middle,
use a map and `popFirst`.

## Limit

A limit lets something happen so many times within a stretch of time, for each user, address or
whatever else you count by.

```ts
const comments = defineLimit("comments", { times: 20, per: 10_000 }); // 20 in any 10 seconds

app.post("/comments", (c) => {
  const taken = comments.of(user).take();
  if (!taken.ok) {
    return c.text("Too many comments", 429, {
      "retry-after": String(Math.ceil(taken.retryAfter / 1000)),
    });
  }
  // … keep the comment
});
```

```rust
let comments = Limit::named("comments", 20, Duration::from_secs(10));

match comments.of(&user).take(update)? {
    Taken::Yes { left } => { /* keep the comment */ }
    Taken::No { retry_after } => { /* answer 429 */ }
}
```

```go
var comments = oleaph.NewLimit("comments", 20, 10*time.Second)

if taken := comments.Of(user).Take(); !taken.OK {
    w.Header().Set("Retry-After", strconv.Itoa(int(math.Ceil(taken.RetryAfter.Seconds()))))
    http.Error(w, "too many comments", http.StatusTooManyRequests)
    return
}
```

- It never lets more than `times` through in any stretch of `per`, whichever nodes the requests
  reach.
- A take that is refused writes nothing and counts for nothing.
- Each take is a write, so it needs a request that may write: not a `GET`. A take also applies or not
  together with the rest of the call. To turn away those who ask too often before the app runs, see
  [how often each may ask](apps.md#limit-how-often-each-may-ask).
- `take(count)` (`take_many` in Rust, `TakeN` in Go) takes several at once, `left` says how many it
  would let through now, and `clear` forgets what was taken.
- Up to 64 times, each is let through again exactly `per` after it was taken. A larger limit keeps
  them in 64 parts, so it may let one through late, by up to a 64th of `per`.

To slow down who guesses passwords, take one for each attempt, and `clear` once the password was
right:

```ts
const attempts = defineLimit("attempts", { times: 5, per: 15 * 60_000 });
```

## Volume

Most apps need no volume. It is for a data structure that maps do not make well, or for a library
that keeps its data in a file. It works like the memory of a Wasm module: pages of 4 KiB, zeros at
first, read and written at any byte.

```ts
const text = defineVolume("text");

if (text.size === 0) text.grow(1); // in pages
text.write(100, new TextEncoder().encode("hello"));
text.read(100, 5);
```

```rust
let text = Volume::named("text");

if text.size(update)? == 0 {
    text.grow(update, 1)?;
}
text.write(update, 100, b"hello")?;
let mut hello = [0; 5];
text.read(update, 100, &mut hello)?;
```

```go
var text = oleaph.NewVolume("text") // an io.ReaderAt and an io.WriterAt

if text.Pages() == 0 {
    text.Grow(1)
}
text.WriteAt([]byte("hello"), 100)
hello := make([]byte, 5)
text.ReadAt(hello, 100)
```

| JavaScript | Rust | Go | Does |
| --- | --- | --- | --- |
| `size` | `size` | `Pages` | how many pages there are |
| `grow(pages)` | `grow` | `Grow` | adds pages of zeros at the end, and returns how many there were |
| `read(offset, length)` | `read` | `ReadAt` | reads bytes, across pages too |
| `write(offset, bytes)` | `write` | `WriteAt` | writes bytes, across pages too |
| `dropBefore(page)` | `drop_before` | `DropBefore` | frees the pages before one; the others keep their places |

A read or a write past the end fails: `RangeError`, or `Error::OutOfBounds` in Rust. In Go, a read
past the end returns `io.EOF`, and a write past it ends the call.

- A page is read from the database once in a call, so reading it again costs little.
- The database keeps a page up to its last byte that is not zero. A page of zeros takes no space.
- A volume may be larger than one shard. What a call must do on one shard goes in one plot:
  `text.inPlot(…)`, `in_plot` in Rust, `InPlot` in Go.

## A type of your own

When two maps must always change together, make them one type. This ranking keeps the score of each
player, and the same scores in order:

```ts
const ranking = defineType("ranking", (scope) => {
  const scores = scope.map("scores", t.text, t.u64);
  const order = scope.map("order", t.tuple(t.u64, t.text), t.empty);
  return {
    set(name: string, score: bigint) {
      const old = db.put(scores, name, score);
      if (old !== undefined) db.delete(order, [old, name]);
      db.put(order, [score, name], true);
    },
    top: (limit: number) =>
      db.range(order, { reverse: true, limit }).map(([[score, name]]) => ({ name, score })),
  };
});

const game = ranking("game");
game.of(room).set("ann", 10n); // each room has its own
game.of(room).top(10);
```

```go
type place struct {
    Score uint64
    Name  string
}

type Ranking struct {
    scores oleaph.Map[string, uint64]
    order  oleaph.Set[place]
}

var game = oleaph.NewType("ranking", func(s oleaph.Scope) Ranking {
    return Ranking{s.Map[string, uint64]("scores"), s.Set[place]("order")}
}).Named("game")

func (r Ranking) Set(name string, score uint64) {
    if old, ok := r.scores.Get(name); ok {
        r.order.Delete(place{old, name})
    }
    r.scores.Put(name, score)
    r.order.Add(place{score, name})
}

game.Of(room).Set("ann", 10)
```

In Rust, implement [`Structure`](../crates/procedures/guest/src/kept/data/structure.rs), whose documentation
has the same example.

`scope` is a place of its own for the type's data. Two types never share a key, whatever they are
called. `scope.set`, `scope.cell`, `scope.journal`, `scope.queue`, `scope.limit` and
`scope.volume` declare the other parts, and `t.empty` is the value of a map whose keys say it all.

The first argument, `"ranking"`, is part of where the data lies. With another one the type starts
empty.

### Change what a type keeps

A type numbers its versions by itself, from 2 on, and says what brings its data to each. It need not
know which apps use it, nor how many migrations they have. Say the first version of this ranking had
`scores` alone, and the second keeps them in order too:

```ts
const ranking = defineType("ranking", make, {
  2: (scope) =>
    each(scope.map("scores", t.text, t.u64), (name, score) =>
      db.put(scope.map("order", t.tuple(t.u64, t.text), t.empty), [score, name], true),
    ),
});
```

```go
var rankings = oleaph.NewType("ranking", newRanking, oleaph.Versions{
    2: func(s oleaph.Scope) []oleaph.Migration {
        r := newRanking(s)
        return []oleaph.Migration{
            oleaph.Each(r.scores, func(name string, score uint64, _ oleaph.Place) { r.order.Add(place{score, name}) }),
        }
    },
})
```

An app says which of its [migrations](apps.md#change-the-data-an-app-keeps) brings its data there:

```ts
defineData({ migrations: { 5: upgrade(game, 2) } });
```

In Go it is `oleaph.Upgrade(game, 2)`. In Rust, [`Structure`](../crates/procedures/guest/src/kept/data/structure.rs)
has a `VERSION` and its `migrations`, and the app says `Scope::named("game").upgrade(5, 2)`.

- One migration changes the data of every room, and of every plot.
- An app that leaves versions out goes through them at once: `upgrade(game, 4)` does what 2, 3 and 4
  say.
- An app that uses the new type and does not say `upgrade` is refused as it is installed.
- A type within another is upgraded by that, in one of its own versions.

## Cache

A `Cache` keeps what a function comes to in the memory of the node, and drops it when anything that
the function read changes. So it is never older than what the function would return now, and an app
has nothing to invalidate:

```ts
const top = defineCache("top", t.json<Row[]>(), (game: string) =>
  db.range(scores, { prefix: [game], reverse: true, limit: 1000 }).map(toRow),
);

top.get("chess"); // worked out once, and again after a score of chess changes
```

In Rust, a `Cache` is a constant that the app names in `Procedures::caches`. See
[`Cache`](../crates/procedures/guest/src/kept/cache.rs), whose documentation has an example.

- Results are kept for calls that only read, such as a `GET`. In a call that writes, the function
  runs each time.
- The function only reads. What it returns may depend on its arguments and on data alone: it fails
  if it asks for the time, for who called or for something random. Give it those as arguments.
- It runs in an instance of the app of its own, so it sees no variable that the call has set.
- A function may use other caches. When what one of them read changes and it still comes to the same,
  the function that uses it does not run again.
- In a call that reads several shards, the node asks each shard before it answers whether the
  results are still right, so that takes one more round trip.
- Use one where the function reads much more than it returns, a hundred values or more, and is
  asked more often than they change. A single value is read as fast without.
- How fast an answer comes tells whether somebody asked the same before. Do not give a secret as an
  argument.

A type of your own declares its caches with `scope.cache("top", type, work)`, which returns the
function to call. In Rust, give the cache the `Scope` as its argument.

For one query to the graph, [`db.cached`](queries.md#answers-that-are-kept) needs no function.

A node keeps up to 64 MiB of results for each shard, up to 32 MiB of those that were made from
several shards, and up to 1 MiB of one. A larger one is worked out each time.

## What to use for…

| You want | Use |
| --- | --- |
| a counter | a `Cell` of `t.i64`, and `add` |
| the newest 50 of something, a chat or a history | a `Journal`, and `last` |
| the same, where one can be edited or deleted | a map by time or by number, and `range` with `reverse` |
| jobs in the order they came | a `Queue` |
| the most urgent job next | a map by `[priority, id]`, and `popFirst` |
| a sum, a count or a ranking of many values, read often | a `Cache` |
| so many requests of one user, and no more | a `Limit` |
| a session, a lock or a code sent by mail | a map, and `expiresIn` |

## Test without a node

Each language has a database in memory that takes the node's place in tests. Its clock stands
still until the test moves it, so what expires can be tested without waiting. In Go, run such a test
in a bubble of [`testing/synctest`](https://pkg.go.dev/testing/synctest), whose clock it goes by.

```ts
// likes.test.ts: node --import @oleaph/app/testing --test
import { testDb } from "@oleaph/app/testing";

beforeEach(() => testDb.clear());

test("one likes a post once", () => {
  assert.equal(likes.of("post").add("ann"), true);
  assert.equal(likes.of("post").add("ann"), false);
});
```

```rust
// Cargo.toml: [dev-dependencies] oleaph-procedure = { …, features = ["testing"] }
use oleaph_procedure::testing::TestDb;

#[test]
fn one_likes_a_post_once() {
    let mut db = TestDb::new();
    let mut like = || db.update(|update| likes().of("post").insert(update, &"ann".to_owned()));
    assert!(like().unwrap());
    assert!(!like().unwrap());
}
```

```go
import "github.com/perforate-org/oleaph-go/oleaphtest"

func TestOneLikesAPostOnce(t *testing.T) {
    oleaphtest.Empty(t)
    if !likes.Of("post").Add("ann") || likes.Of("post").Add("ann") {
        t.Error("ann likes it twice")
    }
}
```

It holds every type of this page but the graph. The graph, search, files and what an app
sends need a node.
