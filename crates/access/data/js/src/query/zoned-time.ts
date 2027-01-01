/** A time of day at an offset from UTC, for which `Temporal` has no type. */

import type { Temporal } from "temporal-polyfill";

import { temporal } from "./engine.ts";

/** `Z`, or how far ahead of UTC a clock is. */
const OFFSET = /^(?:Z|([+-])([01][0-9]|2[0-3]):([0-5][0-9])(?::([0-5][0-9]))?)$/;
const WRITTEN = /^(.*?)(Z|[+-][0-9:]+)$/;

/**
 * A time of day at an offset from UTC: `ZonedTime.from("09:30:00+09:00")`.
 * `Temporal` leaves it out, since a time without a date has no zone. GQL has
 * two types of them: `TIME`, whose offset is written `Z`, and `ZONED TIME`.
 */
export class ZonedTime {
  /** What a clock there shows. */
  readonly time: Temporal.PlainTime;
  /** `Z`, or how far ahead of UTC the clock is, as `+09:00`. */
  readonly offset: string;

  constructor(time: Temporal.PlainTime, offset: string) {
    if (!OFFSET.test(offset)) {
      throw new RangeError(`${offset} is no offset from UTC, as Z or +09:00`);
    }
    this.time = time;
    this.offset = offset;
  }

  /** The time that `text` writes as ISO 8601 has it. */
  static from(text: string): ZonedTime {
    const [, time, offset] = WRITTEN.exec(text) ?? [];
    if (time === undefined || offset === undefined) {
      throw new RangeError(`${text} is no time at an offset from UTC`);
    }
    return new ZonedTime(temporal().PlainTime.from(time), offset);
  }

  get [Symbol.toStringTag](): "ZonedTime" {
    return "ZonedTime";
  }

  toString(): string {
    return `${this.time}${this.offset}`;
  }

  toJSON(): string {
    return this.toString();
  }
}

/** How many seconds ahead of UTC `offset` is, which a {@link ZonedTime} has checked. */
export function secondsAhead(offset: string): number {
  const [, sign, ...parts] = OFFSET.exec(offset) ?? [];
  const [hours = 0, minutes = 0, seconds = 0] = parts.map((part) => Number(part ?? 0));
  const ahead = (hours * 60 + minutes) * 60 + seconds;
  return sign === "-" ? -ahead : ahead;
}

/** How `seconds` ahead of UTC are written. */
export function writtenOffset(seconds: number): string {
  const ahead = Math.abs(seconds);
  const parts = [Math.floor(ahead / 3600), Math.floor(ahead / 60) % 60, ahead % 60];
  const [hours, minutes, rest] = parts.map((part) => String(part).padStart(2, "0"));
  return `${seconds < 0 ? "-" : "+"}${hours}:${minutes}${rest === "00" ? "" : `:${rest}`}`;
}
