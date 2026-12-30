import { expect, test } from "nsh/test";

import type { Rollout } from "./api";
import { failing, going, nextOf, people, reach, stagesOf, when } from "./stages";

const MINUTE = 60_000;

const way = (more: Partial<Rollout> = {}): Rollout => ({
  turn: 3,
  version: "9c1e4abf0d37",
  steps: [
    { share: 0, lasts: 300 },
    { share: 500, lasts: 600 },
    { share: 5000, lasts: 600 },
  ],
  at: 1,
  over: 10 * MINUTE,
  failed: { new: 0, old: 0, shadow: 0 },
  others: "asBefore",
  ...more,
});

test("the steps before are over, and the one it is at is so by the clock", () => {
  expect(stagesOf(way(), 4 * MINUTE)).toEqual([
    { label: "Shadow", note: "5 min", part: 1, place: "past" },
    { label: "5%", note: "10 min", part: 0.4, place: "current" },
    { label: "50%", note: "10 min", part: 0, place: "ahead" },
    { label: "Everyone", note: "", part: 0, place: "ahead" },
  ]);
  // The shards take the step a little after its time.
  expect(stagesOf(way(), 11 * MINUTE)[1]?.part).toBe(1);
  expect(stagesOf(way({ over: null }), 0)[1]?.part).toBe(0.5);
  const steps = [90, 7_200, 259_200].map((lasts, nth) => ({ share: nth + 1, lasts }));
  expect(stagesOf(way({ steps }), 0).map(({ note }) => note)).toEqual(["90 s", "2 h", "3 d", ""]);
  expect(reach({ share: 50 })).toBe("0.5%");
});

test("it goes to the next step once its time is over, and to everybody after the last", () => {
  expect(nextOf(way())).toBe("50%");
  expect(nextOf(way({ at: 2 }))).toBe("Everyone");
  expect(when(way(), 4 * MINUTE)).toBe("In 6 minutes");
  expect(when(way(), 10 * MINUTE)).toBe("Now");
  expect(when(way({ over: null }), 0)).toBe("When resumed");
});

test("one that is held says so, and why if the live version fails", () => {
  expect(going(way()).word).toBe("Rolling out");
  expect(going(way({ over: null })).word).toBe("Held");
  expect(going(way({ over: null, others: "worse" })).word).toBe("Held · live version failing");
});

test("whom the versions failed is counted in people", () => {
  expect(people(1)).toBe("1 person");
  expect(failing({ new: 12, old: 1, shadow: 0 })).toBe("Failed 12 people, live version 1 person");
});
