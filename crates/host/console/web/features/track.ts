// What to draw of what a node recorded.
import type { Track } from "./api";

/** A value at a moment, in milliseconds since the Unix epoch. */
export interface Point {
  readonly at: number;
  readonly value: number;
}

/** How far back a view looks, and how much each of its points stands for, in milliseconds. */
export interface Range {
  readonly span: number;
  readonly step: number;
}

const MINUTE = 60_000;

export const RANGES = {
  hour: { span: 60 * MINUTE, step: MINUTE },
  day: { span: 24 * 60 * MINUTE, step: 10 * MINUTE },
} satisfies Record<string, Range>;

/** The means of `what` in each step of `range` before `until`. A step nothing was recorded in is missing. */
export function points(track: Track, what: "reads" | "writes" | "bytes", range: Range, until: number): Point[] {
  const steps = new Map<number, { sum: number; times: number }>();
  track.at.forEach((at, index) => {
    if (at < until - range.span || at > until) {
      return;
    }
    const start = Math.floor(at / range.step) * range.step;
    const step = steps.get(start) ?? { sum: 0, times: 0 };
    steps.set(start, { sum: step.sum + (track[what][index] ?? 0), times: step.times + 1 });
  });
  return [...steps].map(([at, { sum, times }]) => ({ at, value: sum / times }));
}

/** `points` cut where a step is missing, so that no line runs over a time the node was away. */
export function runs(points: readonly Point[], step: number): Point[][] {
  const cut: Point[][] = [];
  for (const point of points) {
    const run = cut.at(-1);
    const last = run?.at(-1);
    if (run !== undefined && last !== undefined && point.at - last.at <= step) {
      run.push(point);
    } else {
      cut.push([point]);
    }
  }
  return cut;
}

/** The least of 1, 2 or 5 times a power of ten that is no less than `value`, and 1 at least. */
export function ceiling(value: number): number {
  const power = 10 ** Math.floor(Math.log10(Math.max(value, 1)));
  return [1, 2, 5, 10].map((times) => times * power).find((top) => top >= value) ?? value;
}

/** The time of day of `at`, where the browser is. */
export function clock(at: number): string {
  const when = new Date(at);
  return `${String(when.getHours()).padStart(2, "0")}:${String(when.getMinutes()).padStart(2, "0")}`;
}
