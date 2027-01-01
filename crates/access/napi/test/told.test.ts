import assert from "node:assert/strict";
import { test } from "node:test";

import { Writer } from "@oleaph/data/wire";

import { Answer } from "../ts/frame.ts";
import { type Change, changes, type Line, Told } from "../ts/told.ts";

/** A run of rows: where they were, or what they are. */
type Run = readonly [from: number, until: number] | readonly string[];

/** What tells `runs` of an answer whose columns are `head`. */
function telling(runs: readonly Run[], head = "head"): Answer {
  const frame = new Writer().text(head);
  for (const run of runs) {
    const [from, until] = run;
    if (typeof from === "number") {
      frame.byte(0).unsigned(from).unsigned((until as number) - from);
    } else {
      frame.byte(1).unsigned(run.length);
      for (const row of run) frame.text(row as string);
    }
  }
  return new Answer(frame.frame.slice());
}

const layout = (head: Answer) => {
  const name = new TextDecoder().decode(head.rest());
  return { names: [name], row: (read: Answer) => ({ text: read.text() }) };
};
const told = (runs: readonly Run[], last?: Told<{ text: string }>, head?: string) =>
  Told.next(telling(runs, head), layout, last);
const rows = ({ lines }: Told<{ text: string }>) => lines.map(({ row }) => row.text);

test("an answer is what was told before, and what is new", () => {
  const first = told([["a", "b", "c"]]);
  assert.deepEqual(rows(first), ["a", "b", "c"]);
  const next = told([[2, 3], ["x", "y"], [0, 1]], first);
  assert.deepEqual(rows(next), ["c", "x", "y", "a"]);
  assert.equal(next.lines[0], first.lines[2], "a row that was there is the same object");
  assert.deepEqual(rows(told([], next)), []);
});

test("an answer told from the start is known again", () => {
  const first = told([["a", "b", "b"]]);
  assert.equal(told([["a", "b", "b"]], first), first, "the same");
  const next = told([["b", "x", "b", "b"]], first);
  const places = next.lines.map((line) => first.lines.indexOf(line));
  assert.deepEqual(places, [1, -1, 2, -1], "each row is known once");
  const others = told([["a", "b", "b"]], first, "other");
  assert.deepEqual(others.layout.names, ["other"]);
  assert.equal(others.lines.some((line) => first.lines.includes(line)), false, "of other columns");
});

const line = (row: string): Line<string> => ({ row, text: row });
/** A row's name is its first letter. */
const name = (row: string) => row.slice(0, 1);
const said = (all: ReadonlyArray<Change<Line<string>>>) =>
  all.map((change) => [
    change.type,
    change.row.row,
    ...(change.type === "modified" ? [change.before.row] : []),
  ]);

test("rows of the same name are one that was modified", () => {
  const [a, b, c] = ["a1", "b1", "c1"].map(line) as [Line<string>, Line<string>, Line<string>];
  const [b2, d] = ["b2", "d1"].map(line) as [Line<string>, Line<string>];
  assert.deepEqual(said(changes([a, b, c], [d, c, b2], name)), [
    ["removed", "a1"],
    ["added", "d1"],
    ["modified", "b2", "b1"],
  ]);
  assert.deepEqual(said(changes([b], [b2])), [
    ["removed", "b1"],
    ["added", "b2"],
  ]);
  assert.deepEqual(changes([a, b], [b, a], name), [], "they changed places");
});

test("what became of the rows makes the new ones of the old", () => {
  const random = (below: number) => Math.floor(Math.random() * below);
  for (let round = 0; round < 500; round += 1) {
    const before = Array.from({ length: random(6) }, () => line(`${random(3)}${random(3)}`));
    const fresh = Array.from({ length: random(4) }, () => line(`${random(3)}${random(3)}`));
    const after = [...before.filter(() => random(2) === 0), ...fresh];
    const held = before.map(({ row }) => row);
    const take = (row: string) => {
      assert.ok(held.includes(row));
      held.splice(held.indexOf(row), 1);
    };
    for (const change of changes(before, after, name)) {
      if (change.type === "removed") take(change.row.row);
      else {
        if (change.type === "modified") {
          assert.equal(name(change.before.row), name(change.row.row));
          take(change.before.row);
        }
        held.push(change.row.row);
      }
    }
    assert.deepEqual(held.sort(), after.map(({ row }) => row).sort());
  }
});
