import { expect, test } from "nsh/test";

import type { Call, Level } from "./api";
import { ALL, byDay, duration, factsOf, gist, nameOf, older, optionsOf, outcomeOf, partsOf, toneOf } from "./calls";

const DAY = 86_400_000;
const NOON = new Date(2026, 11, 28, 12).getTime();

const line = (number: number, level: Level, text: string) => ({ number, level, text });
const call = (more: Partial<Call> = {}): Call => ({
  at: NOON, app: "shop", trigger: "http", asked: "/pay", status: 200, rows: null, failed: null, level: "info",
  request: "r", shard: "3", version: "ab", took: 7, effort: null, times: 1, nodes: ["1"], printed: 0, lines: [], ...more,
});

test("only what narrows the logs down is asked for", () => {
  expect(optionsOf(ALL)).toEqual({ last: "100" });
  expect(optionsOf(older({ ...ALL, app: "shop", level: "warn", text: "card" }))).toEqual({
    last: "200", app: "shop", level: "warn", text: "card",
  });
});

test("a call is as bad as the worst of it", () => {
  const lines = [line(0, "info", "in"), line(1, "warn", "low\nstock"), line(2, "warn", "slow")];
  expect(toneOf(call())).toBe("ok");
  expect(toneOf(call({ lines }))).toBe("warn");
  expect(toneOf(call({ lines, level: "error" }))).toBe("bad");
  expect(gist(call())).toBe(null);
  expect(gist(call({ lines }))).toBe("low");
  expect(gist(call({ lines, failed: "no stock" }))).toBe("no stock");
  expect(outcomeOf(call())).toBe("200");
  expect(outcomeOf(call({ status: null }))).toBe("Done");
  expect(outcomeOf(call({ status: null, failed: "no stock" }))).toBe("Failed");
  expect(outcomeOf(call({ status: null, failed: "no stock", times: 7 }))).toBe("Failed ×7");
  expect(outcomeOf(call({ status: null, rows: 1 }))).toBe("1 row");
  expect(outcomeOf(call({ status: null, rows: 0 }))).toBe("0 rows");
  expect([call(), call({ app: "@database" })].map(({ app }) => nameOf(app))).toEqual(["shop", "Database"]);
});

test("what a slow statement did is told by name", () => {
  const read = { waited: 0, read: 48_210, indexes: [] };
  expect(factsOf(null)).toEqual([]);
  expect(factsOf(read)).toEqual([{ label: "Rows read", value: "48,210" }, { label: "Index", value: "None" }]);
  expect(factsOf({ waited: 20_000, read: 1, indexes: ["ages", "since"] })).toEqual([
    { label: "Rows read", value: "1" }, { label: "Indexes", value: "ages, since" }, { label: "Waited", value: "20 ms" },
  ]);
});

test("lines that were not kept are counted where they were", () => {
  const [first, last] = [line(0, "info", "a"), line(5, "info", "b")];
  expect(partsOf(call({ printed: 9, lines: [first, last] }))).toEqual([
    first, { number: 1, left: 4 }, last, { number: 6, left: 3 },
  ]);
  expect(partsOf(call({ printed: 1, lines: [first] }))).toEqual([first]);
});

test("calls stand under their day, and those alike keep their keys", () => {
  const calls = [call(), call(), call({ at: NOON - DAY })];
  const days = byDay(calls, NOON);
  expect(days.map(({ name }) => name)).toEqual(["Today", "27 December 2026"]);
  const [today] = days;
  expect(new Set(today?.calls.map(({ key }) => key)).size).toBe(2);
  const later = byDay([call(), ...calls], NOON)[0]?.calls.map(({ key }) => key);
  expect(later?.slice(1)).toEqual(today?.calls.map(({ key }) => key));
});

test("a duration reads in the unit that fits it", () => {
  expect([999, 1_000, 12_400, 1_250_000].map(duration)).toEqual(["<1 ms", "1 ms", "12 ms", "1.3 s"]);
});
