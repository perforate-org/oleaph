// Maps, sets, cells and an app's own types, over the database of tests.

import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import { db, defineCell, defineMap, defineSet, defineType, Refused, t } from "../src/index.ts";
import { testDb } from "../src/testing.ts";

beforeEach(() => testDb.clear());

const numbers = defineMap("numbers", t.u8, t.text);

/** A generator of numbers below `end`, the same for a seed. */
function dice(seed: number): (end: number) => number {
  let state = seed;
  return (end) => {
    state = (Math.imul(state, 1_103_515_245) + 12_345) >>> 0;
    return (state >>> 16) % end;
  };
}

test("a map gives, takes and deletes from its ends as a sorted list does", () => {
  for (let seed = 1; seed <= 20; seed += 1) {
    testDb.clear();
    const [roll, model] = [dice(seed), new Map<number, string>()];
    const sorted = () => [...model].sort(([one], [other]) => one - other);
    const without = (entry: [number, string] | undefined) => {
      if (entry !== undefined) model.delete(entry[0]);
      return entry;
    };
    for (let step = 0; step < 100; step += 1) {
      const [key, limit] = [roll(12), roll(4)];
      switch (roll(6)) {
        case 0:
          assert.deepEqual(db.popFirst(numbers), without(sorted()[0]));
          break;
        case 1:
          assert.deepEqual(db.popLast(numbers), without(sorted().at(-1)));
          break;
        case 2: {
          const gone = sorted().filter(([each]) => each >= key).slice(0, limit);
          gone.forEach(without);
          assert.equal(db.deleteRange(numbers, { gte: key, limit }), gone.length);
          break;
        }
        default:
          assert.equal(db.put(numbers, key, `${step}`), model.get(key));
          model.set(key, `${step}`);
      }
      assert.deepEqual(db.range(numbers), sorted());
      assert.deepEqual(db.first(numbers), sorted()[0]);
      assert.deepEqual(db.last(numbers), sorted().at(-1));
    }
  }
});

test("many keys are read and written at once", () => {
  db.putMany(numbers, [[2, "b"], [1, "a"], [2, "c"]]);
  assert.deepEqual(db.range(numbers), [[1, "a"], [2, "c"]]);
  assert.deepEqual(db.getMany(numbers, [2, 3, 1, 2]), ["c", undefined, "a", "c"]);
  assert.deepEqual(db.getMany(numbers, []), []);
  db.putMany(numbers, new Map([[1, ""], [3, "d"]]), { expiresIn: 5 });
  assert.deepEqual(db.getMany(numbers, [1, 3]), ["", "d"]);
  testDb.advance(5);
  assert.deepEqual(db.range(numbers), [[2, "c"]]);
});

test("deleting a range leaves the rest, and other maps", () => {
  const other = defineMap("other", t.u8, t.text);
  for (const map of [numbers, other]) {
    for (const key of [1, 2, 3]) db.put(map, key, "");
  }
  assert.equal(db.deleteRange(numbers, { gte: 2 }), 2);
  assert.equal(db.deleteRange(numbers), 1);
  assert.equal(db.deleteRange(numbers, {}), 0);
  assert.equal(db.range(other).length, 3);
});

test("a set holds each thing once, apart for each key", () => {
  const likes = defineSet("likes", t.text);
  const post = likes.of("p1");
  assert.deepEqual([post.add("bob"), post.add("ann"), post.add("bob")], [true, true, false]);
  assert.deepEqual([post.has("bob"), likes.of("p2").has("bob"), likes.has("bob")], [true, false, false]);
  assert.deepEqual(post.range(), ["ann", "bob"]);
  assert.deepEqual(post.range({ reverse: true, limit: 1 }), ["bob"]);
  assert.deepEqual([post.delete("bob"), post.delete("bob")], [true, false]);
  assert.deepEqual(post.range(), ["ann"]);
  post.add("cat");
  assert.deepEqual([post.deleteRange({ gt: "ann" }), post.deleteRange(), post.range()], [1, 1, []]);
});

test("a cell holds one value, for as long as it is lent", () => {
  const views = defineCell("views", t.i64);
  const page = views.of("a");
  assert.equal(page.get(), undefined);
  assert.deepEqual([page.add(2n), page.add(3n), page.get()], [2n, 5n, 5n]);
  assert.equal(views.of("b").get(), undefined);
  assert.equal(page.set(7n, { expiresIn: 50 }), 5n);
  testDb.advance(49);
  assert.equal(page.add(1n), 8n);
  testDb.advance(1);
  assert.equal(page.get(), undefined);
  assert.equal(db.now(), 50n);
  assert.deepEqual([page.set(4n), page.delete(), page.delete()], [undefined, 4n, undefined]);
});

test("a type of an app's own keeps one of each name and key", () => {
  const ranking = defineType("ranking", (scope) => {
    const scores = scope.map("scores", t.text, t.u64);
    const order = scope.map("order", t.tuple(t.u64, t.text), t.empty);
    return {
      set(name: string, score: bigint) {
        const old = db.put(scores, name, score);
        if (old !== undefined) db.delete(order, [old, name]);
        db.put(order, [score, name], true);
      },
      top: (limit: number) => db.range(order, { reverse: true, limit }).map(([[, name]]) => name),
    };
  });
  const game = ranking("game");
  game.set("ann", 10n);
  game.set("bob", 20n);
  game.set("ann", 30n);
  game.of("lobby").set("cat", 1n);
  assert.deepEqual(game.top(5), ["ann", "bob"]);
  assert.deepEqual(ranking("game").of("lobby").top(5), ["cat"]);
  assert.deepEqual(ranking("other").top(5), []);
});

test("the database of a test refuses what a node does, and says what it lacks", () => {
  const texts = defineMap("n", t.text, t.text);
  const counts = defineMap("n", t.text, t.i64);
  db.put(texts, "a", "x");
  assert.throws(() => db.add(counts, "a", 1n), new Refused("not-an-integer"));
  db.put(counts, "b", 2n ** 63n - 1n);
  assert.throws(() => db.add(counts, "b", 1n), new Refused("overflow"));
  assert.equal(db.add(counts, "b", -1n), 2n ** 63n - 2n);
  assert.equal(db.get(db.shared(texts), "a"), undefined);
  assert.throws(() => db.gql("RETURN 1 AS one"), /no gql/);
});
