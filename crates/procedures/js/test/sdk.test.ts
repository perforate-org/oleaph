// The parts of the SDK that need no host: calls, the arguments
// replies carry, procedures and cards.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Call, Failed } from "../src/call.ts";
import { Card } from "../src/cards.ts";
import { defineMap, t } from "@oleaph/data";
import { procedures } from "../src/procedures.ts";
import { answer, fired, reply } from "../src/replies.ts";

const utf8 = new TextEncoder();
const users = () => defineMap("users", t.u32, t.text);
const bytes = (...said: number[]) => Uint8Array.from(said);

test("a call gives its name, prefixes and arguments", () => {
  const call = new Call("spend", [utf8.encode("p")], [utf8.encode("alice"), utf8.encode("10"), bytes(0xff)]);
  assert.equal(call.text(0), "alice");
  assert.equal(call.value(1, t.i64), 10n);
  assert.throws(() => call.arg(3), new Failed("no argument 3"));
  assert.throws(() => call.text(2), new Failed("argument 2 is not text"));
  assert.throws(() => call.value(0, t.i64), /integer/);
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
