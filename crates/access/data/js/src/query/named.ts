/**
 * Tells dates, times and durations by the names their types go by. Not by
 * their classes: a program may bring another polyfill of `Temporal` than
 * this package does, and one that has none of them need not load it.
 */

import type { Temporal } from "temporal-polyfill";

import type { ZonedTime } from "./zoned-time.ts";

/** The types that a query knows, by the names their values go by. */
export type Named = {
  /** GQL's `DATE`. */
  "Temporal.PlainDate": Temporal.PlainDate;
  /** `LOCAL TIME`. */
  "Temporal.PlainTime": Temporal.PlainTime;
  /** `LOCAL DATETIME`. */
  "Temporal.PlainDateTime": Temporal.PlainDateTime;
  /** `DATETIME`, a moment in UTC. */
  "Temporal.Instant": Temporal.Instant;
  /** `ZONED DATETIME`, whose zone is its offset from UTC. */
  "Temporal.ZonedDateTime": Temporal.ZonedDateTime;
  /** `DURATION`. */
  "Temporal.Duration": Temporal.Duration;
  /** `TIME` and `ZONED TIME`. */
  ZonedTime: ZonedTime;
};

/** A date, a time or a duration, as a query has them. */
export type TemporalValue = Named[keyof Named];

/** The name that `value` goes by: `Temporal.PlainDate`, or `Object`. */
export const nameOf = (value: object): string => Object.prototype.toString.call(value).slice(8, -1);

/** Whether `value` is of the type that goes by `name`. */
export function isNamed<N extends keyof Named>(value: object, name: N): value is Named[N] {
  return nameOf(value) === name;
}

/** Whether `value` is a date, a time or a duration, also one that no query knows. */
export function isTemporal(value: object): boolean {
  const name = nameOf(value);
  return name.startsWith("Temporal.") || name === "ZonedTime";
}
