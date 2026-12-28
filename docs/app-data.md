# What an app keeps

An [app](apps.md) keeps its data in the database it runs in. It declares each piece once, with a
name and the types of what it holds, and reads and writes it like a collection of its language.

| Type | Holds | For example |
| --- | --- | --- |
| [`Map`](#map) | values by key, in key order | users by id |
| [`Set`](#set) | things, each once and in order | who liked a post |
| [`Cell`](#cell) | one value | settings, or a counter |
| [`Volume`](#volume) | bytes you lay out yourself | the file of a library |
| [your own](#a-type-of-your-own) | what you build of these | a ranking |
| [graph](queries.md) | nodes, edges and their properties | who follows whom |

Everything a call writes applies together, or not at all when it fails.

The same data can be used from JavaScript and from Rust: both lay it out in the same bytes.
In JavaScript, import from `@oleaph/app`. In Rust, use the crate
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

In Rust, a struct can be a value once it implements
[`Value`](../crates/access/data/src/value.rs), which says its bytes.

A map is sorted by its keys, so it also gives its two ends and clears a part of itself:

| JavaScript | Rust | Does |
| --- | --- | --- |
| `db.first(map)`, `db.last(map)` | `first`, `last` | reads the first or last entry |
| `db.popFirst(map)`, `db.popLast(map)` | `pop_first`, `pop_last` | removes it, and returns it |
| `db.deleteRange(map, { prefix: [room] })` | `remove_range(&map, &bounds, limit)` | removes a range, and returns how many entries there were |

A call has a [limit](apps.md#limits) on how much it does. Give `deleteRange` a `limit` where there
may be many thousands of entries, and call again until it returns less than that.

### Many entries at once in JavaScript

`getMany` and `putMany` do in one step what `get` and `put` would do once for each entry. For a
thousand entries they take about half the time:

```ts
db.putMany(users, [["ann", { name: "Ann" }], ["bob", { name: "Bob" }]]);
db.getMany(users, ["ann", "cat"]); // [{ name: "Ann" }, undefined]
```

In Rust, a loop is as fast.

### Values that expire

```ts
db.put(sessions, id, user, { expiresIn: 30 * 60_000 }); // half an hour
```

```rust
update.put_expiring(&sessions, &id, &user, Duration::from_secs(30 * 60))?;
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

`of` picks one of many: here, each post has a set of its own. The key may be text, an integer or
bytes, or several of them (`of(year, month)`, or `of(&(year, month))` in Rust). There is nothing to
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

Each `set` writes the whole value, so keep it small, 64 KiB at most as a guide. Put a long list in
a map, one entry for each item.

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

| JavaScript | Rust | Does |
| --- | --- | --- |
| `size` | `size` | how many pages there are |
| `grow(pages)` | `grow` | adds pages of zeros at the end, and returns how many there were |
| `read(offset, length)` | `read` | reads bytes, across pages too |
| `write(offset, bytes)` | `write` | writes bytes, across pages too |
| `dropBefore(page)` | `drop_before` | frees the pages before one; the others keep their places |

A read or a write past the end fails: `RangeError`, or `Error::OutOfBounds` in Rust.

- A page is read from the database once in a call, so reading it again costs little.
- The database keeps a page up to its last byte that is not zero. A page of zeros takes no space.
- A volume may be larger than one shard. What a call must do on one shard goes in one plot:
  `text.inPlot(…)`, `in_plot` in Rust.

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

In Rust, implement [`Structure`](../crates/procedures/guest/src/kept/scope.rs), whose documentation
has the same example.

`scope` is a place of its own for the type's data. Two types never share a key, whatever they are
called. `scope.set`, `scope.cell` and `scope.volume` declare the other parts, and `t.empty` is the
value of a map whose keys say it all.

The first argument, `"ranking"`, is part of where the data lies. Change it when the parts come to
mean something else, and the new type starts empty.

## What to use for…

| You want | Use |
| --- | --- |
| a counter | a `Cell` of `t.i64`, and `add` |
| the newest 50 of something | a map by time or by number, and `range` with `reverse` |
| the most urgent job next | a map by `[priority, id]`, and `popFirst` |
| a session, a lock or a code sent by mail | a map, and `expiresIn` |

## Test without a node

Both languages have a database in memory that takes the node's place in tests. Its clock stands
still until the test moves it, so what expires can be tested without waiting.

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

It holds maps, sets, cells, volumes and your own types. The graph, search, files and what an app
sends need a node.
