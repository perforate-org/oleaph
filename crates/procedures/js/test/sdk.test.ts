// The parts of the SDK that need no host: maps' ranges, calls, the
// arguments replies carry, procedures and cards.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Call, Failed } from "../src/call.ts";
import { Card } from "../src/cards.ts";
import * as keys from "../src/key.ts";
import { Map, type Range } from "../src/map.ts";
import { procedures } from "../src/procedures.ts";
import { answer, fired, reply } from "../src/replies.ts";
import * as values from "../src/value.ts";

const utf8 = new TextEncoder();
const users = () => Map.named("users", keys.u32, values.text);
const bytes = (...said: number[]) => Uint8Array.from(said);

function contains(range: Range | undefined, key: Uint8Array): boolean {
  if (range === undefined) return false;
  const before = (left: Uint8Array, right: Uint8Array) =>
    Buffer.compare(Buffer.from(left), Buffer.from(right)) < 0;
  return !before(key, range.start) && (range.end === undefined || before(key, range.end));
}

test("a range holds the keys in it and no other", () => {
  const map = users();
  for (const [low, high] of [[0, 0], [3, 7], [7, 3], [0, 4294967295]] as const) {
    for (const key of [0, 2, 3, 5, 7, 8, 4294967295]) {
      const at = map.key(key);
      const from = { key: low, inclusive: true };
      assert.equal(contains(map.range({ from, to: { key: high, inclusive: false } }), at), low <= key && key < high);
      assert.equal(contains(map.range({ from, to: { key: high, inclusive: true } }), at), low <= key && key <= high);
      assert.equal(contains(map.range({ from: { key: low, inclusive: false } }), at), low < key);
      assert.equal(contains(map.range(), at), true);
    }
  }
  const other = Map.named("posts", keys.u32, values.text);
  assert.equal(contains(map.range(), other.key(1)), false, "another map's key");
  assert.equal(map.range({ from: { key: 5, inclusive: true }, to: { key: 5, inclusive: false } }), undefined);
});

test("a map in a plot lies after the plot key, and a whole map sees every key", () => {
  const cart = Map.named("cart", keys.u32, values.text).inPlot(keys.u32, 7);
  assert.deepEqual(
    cart.key(1),
    bytes(0xff, 0, 0xff, 0, 0xff, 0, 0xff, 7, 0, 1, ...utf8.encode("cart"), 0, 1, 0, 0, 0, 1),
  );
  const whole = Map.whole(keys.raw, values.bytes);
  assert.deepEqual(whole.key(utf8.encode("counter/1")), utf8.encode("counter/1"));
  assert.deepEqual(whole.range(), { start: new Uint8Array(), end: undefined });
  assert.throws(() => users().readKey(Map.named("posts", keys.u32, values.text).key(1)), /outside/);
  assert.deepEqual(users().prefix, bytes(...utf8.encode("users"), 0, 1));
});

test("integers out of their width do not encode", () => {
  assert.throws(() => keys.u8.encode(256, []), RangeError);
  assert.throws(() => keys.i8.encode(-129, []), RangeError);
  assert.throws(() => keys.u32.encode(1.5, []), RangeError);
  assert.throws(() => values.i64.toBytes(1n << 63n), RangeError);
  assert.throws(() => values.i64.fromBytes(utf8.encode("007")), /integer/);
  assert.throws(() => values.i64.fromBytes(utf8.encode("9223372036854775808")), /integer/);
  assert.throws(() => values.bool.fromBytes(utf8.encode("2")), /truth/);
});

test("a call gives its name, prefixes and arguments", () => {
  const call = new Call("spend", [utf8.encode("p")], [utf8.encode("alice"), utf8.encode("10"), bytes(0xff)]);
  assert.equal(call.text(0), "alice");
  assert.equal(call.value(1, values.i64), 10n);
  assert.throws(() => call.arg(3), new Failed("no argument 3"));
  assert.throws(() => call.text(2), new Failed("argument 2 is not text"));
  assert.throws(() => call.value(0, values.i64), /integer/);
});

test("replies read as their handler is called", () => {
  const ctx = utf8.encode("ctx");
  assert.deepEqual(fired([ctx, bytes(9)]), { context: ctx });
  for (const broken of [[], [ctx], [ctx, bytes(7)], [ctx, bytes(9), ctx]]) {
    assert.throws(() => fired(broken), /no timer/);
  }
  assert.deepEqual(answer([ctx, bytes(0, 1, 0xf4), utf8.encode("body"), utf8.encode("etag"), utf8.encode("7")]), {
    context: ctx,
    fetched: { ok: true, response: { status: 500, body: utf8.encode("body"), headers: [[utf8.encode("etag"), utf8.encode("7")]] } },
  });
  for (const [tag, why] of [[1, "timed-out"], [2, "forbidden"], [3, "too-large"], [4, "failed"], [11, "disagreed"]] as const) {
    assert.deepEqual(answer([ctx, bytes(tag)]).fetched, { ok: false, why });
  }
  for (const broken of [[], [ctx], [ctx, bytes(9)], [ctx, bytes(0, 2, 0)], [ctx, bytes(0, 2, 0), ctx, ctx]]) {
    assert.throws(() => answer(broken), /no answer/);
  }
  assert.deepEqual(reply([ctx, bytes(7), utf8.encode("ok")]).replied, { ok: true, returned: "replied", said: utf8.encode("ok") });
  assert.deepEqual(reply([ctx, bytes(8), utf8.encode("no")]).replied, { ok: true, returned: "failed", said: utf8.encode("no") });
  for (const [tag, why] of [[5, "refused"], [6, "expired"], [10, "unknown"]] as const) {
    assert.deepEqual(reply([ctx, bytes(tag)]).replied, { ok: false, why });
  }
  for (const broken of [[], [ctx], [ctx, bytes(9)], [ctx, bytes(7)], [ctx, bytes(9), ctx]]) {
    assert.throws(() => reply(broken), /no reply/);
  }
});

test("procedures run what a call names, fail with what they throw, and say their cards", () => {
  const exported = procedures(
    {
      echo: (call) => call.text(0),
      raw: (call) => call.arg(0),
      fail: () => {
        throw new Failed("no");
      },
    },
    [Card.query("echo", "Says its argument.").reads(users()).takes("said", "text", "what to say").answers("said")],
  );
  assert.deepEqual(exported.call("echo", [], [utf8.encode("hi")]), utf8.encode("hi"));
  assert.deepEqual(exported.call("raw", [], [bytes(0, 1)]), bytes(0, 1));
  assert.throws(() => exported.call("fail", [], []), (thrown: unknown) => {
    assert.deepEqual(thrown, utf8.encode("no"));
    return true;
  });
  assert.throws(() => exported.call("toString", [], []), (thrown: unknown) => {
    assert.deepEqual(thrown, utf8.encode("no such procedure"));
    return true;
  });
  assert.deepEqual(exported.catalog(), [
    {
      name: "echo",
      description: "Says its argument.",
      access: "query",
      prefixes: [users().prefix],
      parameters: [{ name: "said", description: "what to say", kind: "text", required: true }],
      results: ["said"],
    },
  ]);
  const update = Card.update("spend", "Spends.").mayTake("cost", "integer", "how much").said();
  assert.equal(update.access, "update");
  assert.equal(update.parameters[0]?.required, false);
});
