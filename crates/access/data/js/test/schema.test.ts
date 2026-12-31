import assert from "node:assert/strict";
import { test } from "node:test";

import { z } from "zod";

import { DecodeError, type StandardSchema, t } from "../src/index.ts";

const bytes = (said: unknown) => new TextEncoder().encode(JSON.stringify(said));

const user = t.json(
  z.object({
    name: z.string(),
    tags: z.array(z.string()).default([]),
    born: z.codec(z.iso.datetime(), z.date(), {
      decode: (text) => new Date(text),
      encode: (date) => date.toISOString(),
    }),
  }),
);

test("what a schema makes of the JSON is what is read", () => {
  const born = new Date(0);
  const alice: { name: string; tags: string[]; born: Date } = user.value.fromBytes(
    bytes({ name: "Alice", born }),
  );
  assert.deepEqual(alice, { name: "Alice", tags: [], born });
  assert.deepEqual(user.value.fromBytes(user.value.toBytes(alice)), alice);
  assert.deepEqual(user.read({ name: "Alice", tags: [], born: "1970-01-01T00:00:00Z" }), alice);
});

test("what a schema refuses is neither read nor written", () => {
  const wrong = { name: "Alice", tags: ["a", 1], born: "today" };
  const says = (error: Error) => {
    assert.match(error.message, /tags\.1: .*; born: /);
    assert.ok(Array.isArray(error.cause) && error.cause.length === 2);
    return true;
  };
  assert.throws(() => user.value.fromBytes(bytes(wrong)), DecodeError);
  assert.throws(() => user.value.fromBytes(bytes(wrong)), says);
  assert.throws(() => user.read(wrong as never), DecodeError);
  assert.throws(() => user.value.toBytes(wrong as never), TypeError);
  assert.throws(() => user.value.toBytes(wrong as never), says);
  assert.throws(() => t.json(z.string()).value.fromBytes(bytes(1)), /^DecodeError: Invalid/);
});

test("what would not read back is not written", () => {
  const length = t.json(z.string().transform((text) => text.length));
  assert.equal(length.value.fromBytes(bytes("four")), 4);
  assert.throws(() => length.value.toBytes(4), TypeError);
  assert.throws(() => t.json(z.number()).value.toBytes(Number.NaN), TypeError);
});

test("a schema checks at once", () => {
  const late: StandardSchema<number> = {
    "~standard": { version: 1, vendor: "test", validate: async () => Promise.reject(new Error("late")) },
  };
  assert.throws(() => t.json(late).value.fromBytes(bytes(1)), /at once/);
  assert.throws(() => t.json(late).value.toBytes(1), /at once/);
});

test("a schema tells its failures by the names of the parts, as objects or not", () => {
  const issues = [{ message: "no", path: [{ key: "a" }, 0] }, { message: "neither" }];
  const none: StandardSchema<never> = {
    "~standard": { version: 1, vendor: "test", validate: () => ({ issues }) },
  };
  assert.throws(() => t.json(none).value.fromBytes(bytes(1)), {
    name: "DecodeError",
    message: "a.0: no; neither",
  });
});
