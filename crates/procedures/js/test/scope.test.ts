// How scopes lie: byte for byte as `oleaph-procedure` lays the same out, in
// src/scope/tests.rs there.

import assert from "node:assert/strict";
import { test } from "node:test";

import { t } from "@oleaph/data";
import { defineCell } from "../src/cell.ts";
import { Scope } from "../src/scope.ts";
import { defineSet } from "../src/set.ts";
import { defineType } from "../src/structure.ts";

const bytes = (said: string) => Uint8Array.from(said, (each) => each.charCodeAt(0));

test("a scope lies as the Rust SDK lays it out", () => {
  const game = Scope.named("game");
  assert.deepEqual(game.prefix, bytes("\xfe\x01game\0\x01"));
  assert.deepEqual(
    game.of("r\0", 7, -1n, Uint8Array.of(0, 9)).prefix,
    bytes("\xfe\x01game\0\x01\x02r\0\xff\0\x01\x037\0\x01\x03-1\0\x01\x04\0\xff\x09\0\x01"),
  );
  assert.deepEqual(game.map("m", t.u8, t.u8).key(5), bytes("\xfe\x01game\0\x01\x01m\0\x01\x10\x05"));
  const one = defineType("one", (scope) => ({ prefix: scope.map("m", t.u8, t.u8).prefix }));
  assert.deepEqual(one("game").prefix, bytes("\xfe\x01game\0\x01\x05one\0\x01\x01m\0\x01\x10"));
  assert.deepEqual(one("game").of("a").prefix, one.over(game.of("a")).prefix);
  assert.deepEqual(one("game").inPlot(t.u8, 7).prefix, one.over(game.inPlot(t.u8, 7)).prefix);
  assert.deepEqual(game.set("s", t.u8).prefix, bytes("\xfe\x01game\0\x01\x01s\0\x01\x11"));
  assert.deepEqual(game.cell("c", t.u8).prefix, bytes("\xfe\x01game\0\x01\x01c\0\x01\x12"));
  assert.deepEqual(game.journal("j", t.u8).prefix, bytes("\xfe\x01game\0\x01\x01j\0\x01\x14"));
  assert.deepEqual(game.queue("q", t.u8).prefix, bytes("\xfe\x01game\0\x01\x01q\0\x01\x15"));
  assert.deepEqual(game.limit("l", { times: 1, per: 1 }).prefix, bytes("\xfe\x01game\0\x01\x01l\0\x01\x16"));
  assert.deepEqual(game.volume("v").prefix, bytes("\xfe\x01game\0\x01\x01v\0\x01\x13"));
  assert.deepEqual(game.inPlot(t.u8, 7).prefix, bytes("\xff\x07\0\x01\xfe\x01game\0\x01"));
});

test("a set and a cell are of a key, or in a plot, as their scope is", () => {
  const [likes, views] = [defineSet("game", t.text), defineCell("game", t.i64)];
  const game = Scope.named("game");
  const kind = (scope: Scope, tag: number) => Uint8Array.of(...scope.prefix, tag);
  assert.deepEqual(likes.of("a", 7n).prefix, kind(game.of("a").of(7), 0x11));
  assert.deepEqual(likes.inPlot(t.text, "p").prefix, kind(game.inPlot(t.text, "p"), 0x11));
  assert.deepEqual(views.of("a").prefix, kind(game.of("a"), 0x12));
  assert.deepEqual(views.inPlot(t.text, "p").prefix, kind(game.inPlot(t.text, "p"), 0x12));
  for (const wrong of [1.5, NaN, 2 ** 53]) {
    assert.throws(() => likes.of(wrong), RangeError);
  }
});
