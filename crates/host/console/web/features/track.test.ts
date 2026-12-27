import { expect, test } from "nsh/test";

import { ceiling, points, RANGES, runs } from "./track";

const MINUTE = 60_000;
const track = {
  at: [0, 1, 2, 5, 90].map((minute) => minute * MINUTE),
  reads: [10, 20, 30, 40, 50],
  writes: [0, 0, 0, 0, 0],
  bytes: [1, 1, 1, 1, 1],
};

test("an hour is drawn by the minute, and a day by ten", () => {
  const hour = points(track, "reads", RANGES.hour, 60 * MINUTE);
  expect(hour.map(({ value }) => value)).toEqual([10, 20, 30, 40]);
  const later = points(track, "reads", RANGES.hour, 100 * MINUTE);
  expect(later).toEqual([{ at: 90 * MINUTE, value: 50 }]);
  const day = points(track, "reads", RANGES.day, 100 * MINUTE);
  expect(day).toEqual([
    { at: 0, value: 25 },
    { at: 90 * MINUTE, value: 50 },
  ]);
});

test("no line runs over a time the node was away", () => {
  const cut = runs(points(track, "reads", RANGES.hour, 60 * MINUTE), MINUTE);
  expect(cut.map((run) => run.length)).toEqual([3, 1]);
  expect(runs([], MINUTE)).toEqual([]);
});

test("the top of a scale is a round number", () => {
  expect([0, 1, 3, 12, 60, 100, 501].map(ceiling)).toEqual([1, 1, 5, 20, 100, 100, 1000]);
});
