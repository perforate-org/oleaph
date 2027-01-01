// Caches, in the database of a test: it works their results out each time.

import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import { t } from "@oleaph/data";
import * as db from "../src/db.ts";
import { defineCache } from "../src/results.ts";
import type { ScopeKey } from "../src/scope.ts";
import { defineSet } from "../src/set.ts";
import { defineType } from "../src/structure.ts";
import { testDb } from "../src/testing.ts";

beforeEach(() => testDb.clear());

const names = defineSet("names", t.text);

test("a cache returns what its function would return now", () => {
  const all = defineCache("all", t.json<string[]>(), () => names.range());
  assert.deepEqual(all.get(), []);
  names.add("ann");
  assert.deepEqual(all.get(), ["ann"]);
});

test("a cache takes each kind of argument as it is", () => {
  const seen: ScopeKey[][] = [];
  const kinds = defineCache("kinds", t.text, (...args: ScopeKey[]) => {
    seen.push(args);
    return args.map((arg) => typeof arg).join();
  });
  const args = ["7", 7, -7n, Uint8Array.of(0, 255), 0.5];
  assert.equal(kinds.get(...args), "string,number,bigint,object,number");
  assert.deepEqual(seen, [args, args], "worked out twice, to compare");
  assert.throws(() => kinds.get(Number.NaN), /no NaN/);
});

test("a structure has caches, each over its own scope", () => {
  const list = defineType("list", (scope) => {
    const items = scope.set("items", t.text);
    const many = scope.cache("many", t.u32, (from: string) => items.range({ gte: from }).length);
    const inner = scope.scope("inner").cache("many", t.u32, () => many("") + 1);
    return { add: (item: string) => items.add(item), many, inner };
  });
  const lists = list("lists");
  lists.add("a");
  for (const item of ["a", "b", "c"]) lists.of("mine", 1n).add(item);
  lists.inPlot(t.u8, 7).add("z");
  assert.deepEqual([lists.many(""), lists.many("b")], [1, 0]);
  assert.deepEqual([lists.of("mine", 1).many(""), lists.of("mine", 1).many("b")], [3, 2]);
  assert.equal(lists.inPlot(t.u8, 7).inner(), 2);
});

test("a cache of no structure, or another of the same name, is told so", () => {
  defineCache("once", t.u8, () => 1);
  assert.throws(() => defineCache("once", t.u8, () => 2), /two caches are named once/);
  const outer = defineType("outer", (scope) => ({ late: () => scope.cache("late", t.u8, () => 1)() }));
  assert.throws(() => outer("one").late(), /no cache outer.late is defined as the app starts/);
});

test("the function of a cache only reads, and nothing but data", () => {
  const writes = defineCache("writes", t.bool, () => names.add("bob"));
  assert.throws(() => writes.get(), /read-only/);
  const now = defineCache("now", t.u64, () => db.now());
  assert.throws(() => now.get(), /cannot depend on the time/);
  let count = 0;
  const counts = defineCache("counts", t.u32, () => ++count);
  assert.throws(() => counts.get(), /another result/);
  const late = defineCache("late", t.text, (async () => "late") as unknown as () => string);
  assert.throws(() => late.get(), /is async/);
  assert.equal(names.add("bob"), true, "the call itself writes again");
});
