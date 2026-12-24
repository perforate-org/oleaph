/** Dates, times and durations, as a query tells them apart. */

/** How many nanoseconds a millisecond has, and milliseconds a second. */
const PER_MILLI = 1_000_000;
const MILLIS = 1000;

/** How many nanoseconds a second has, and seconds a day. */
const NANOS = 1_000_000_000n;
const DAY = 86_400n;

/**
 * What a date, a time or a duration is made of. `"local"` ones say what a
 * clock shows, not where; `offset` is how many seconds a zone is ahead of
 * UTC; and `days` and `seconds` count from the start of 1970.
 */
export type TemporalParts =
  | { readonly kind: "date"; readonly days: number }
  | { readonly kind: "time" | "local-time"; readonly nanos: bigint }
  | {
      readonly kind: "datetime" | "local-datetime";
      readonly seconds: bigint;
      readonly nanos: number;
    }
  | {
      readonly kind: "zoned-datetime";
      readonly seconds: bigint;
      readonly nanos: number;
      readonly offset: number;
    }
  | { readonly kind: "zoned-time"; readonly nanos: bigint; readonly offset: number }
  | { readonly kind: "duration"; readonly months: number; readonly nanos: bigint };

/**
 * A date, a time or a duration in a query's parameters or its result, to the
 * nanosecond. A `Date` will do as a parameter that is a datetime.
 *
 * As text it is ISO 8601's, which `Temporal` reads:
 * `Temporal.PlainDate.from(String(value))`.
 */
export class TemporalValue {
  readonly parts: TemporalParts;

  constructor(parts: TemporalParts) {
    this.parts = parts;
  }

  /** The datetime that `date` is. */
  static from(date: Date): TemporalValue {
    const millis = date.getTime();
    if (Number.isNaN(millis)) {
      throw new RangeError("an invalid date");
    }
    const seconds = Math.floor(millis / MILLIS);
    const nanos = (millis - seconds * MILLIS) * PER_MILLI;
    return new TemporalValue({ kind: "datetime", seconds: BigInt(seconds), nanos });
  }

  /**
   * The moment a datetime, or one of a zone, is, to the millisecond before
   * it, or midnight UTC of a date; nothing for what is no moment.
   */
  toDate(): Date | undefined {
    const { parts } = this;
    switch (parts.kind) {
      case "date":
        return new Date(parts.days * Number(DAY) * MILLIS);
      case "datetime":
      case "zoned-datetime":
        return new Date(Number(parts.seconds) * MILLIS + Math.floor(parts.nanos / PER_MILLI));
      default:
        return undefined;
    }
  }
  /** It as ISO 8601 writes it: `2026-12-24T09:30:00.5+09:00`, `P1MT60S`. */
  toString(): string {
    const { parts } = this;
    switch (parts.kind) {
      case "date":
        return day(BigInt(parts.days));
      case "time":
        return `${clock(parts.nanos)}Z`;
      case "local-time":
        return clock(parts.nanos);
      case "zoned-time":
        return clock(parts.nanos) + zone(parts.offset);
      case "datetime":
        return `${shown(parts.seconds, parts.nanos)}Z`;
      case "local-datetime":
        return shown(parts.seconds, parts.nanos);
      case "zoned-datetime":
        return shown(parts.seconds + BigInt(parts.offset), parts.nanos) + zone(parts.offset);
      case "duration":
        return duration(parts.months, parts.nanos);
    }
  }
}

const two = (value: number | bigint): string => String(value).padStart(2, "0");

/** The fraction of a second that `nanos` are, after its point. */
function fraction(nanos: bigint): string {
  return nanos === 0n ? "" : `.${String(nanos).padStart(9, "0").replace(/0+$/, "")}`;
}

/** What a clock shows `nanos` after midnight. */
function clock(nanos: bigint): string {
  const seconds = nanos / NANOS;
  const minutes = seconds / 60n;
  const shown = [minutes / 60n, minutes % 60n, seconds % 60n].map(two).join(":");
  return shown + fraction(nanos % NANOS);
}

/** What a calendar and a clock show `seconds` and `nanos` after 1970 began. */
function shown(seconds: bigint, nanos: number): string {
  const ofDay = ((seconds % DAY) + DAY) % DAY;
  return `${day((seconds - ofDay) / DAY)}T${clock(ofDay * NANOS + BigInt(nanos))}`;
}

/** How many days 400 years have, after which the calendar repeats. */
const ERA = 146_097n;

/** The day `days` after the first of 1970: a `Date` knows the near ones only. */
function day(days: bigint): string {
  const near = ((days % ERA) + ERA) % ERA;
  const date = new Date(Number(near * DAY) * MILLIS);
  const year = Number((days - near) / ERA) * 400 + date.getUTCFullYear();
  const digits = String(Math.abs(year));
  const written =
    year >= 0 && year <= 9999
      ? digits.padStart(4, "0")
      : `${year < 0 ? "-" : "+"}${digits.padStart(6, "0")}`;
  return `${written}-${two(date.getUTCMonth() + 1)}-${two(date.getUTCDate())}`;
}

/** How far ahead of UTC a zone is, `offset` being seconds. */
function zone(offset: number): string {
  const ahead = Math.abs(offset);
  const minutes = Math.floor(ahead / 60);
  const whole = `${offset < 0 ? "-" : "+"}${two(Math.floor(minutes / 60))}:${two(minutes % 60)}`;
  return ahead % 60 === 0 ? whole : `${whole}:${two(ahead % 60)}`;
}

/** A duration, whose sign comes first when its parts share it. */
function duration(months: number, nanos: bigint): string {
  if (months <= 0 && nanos <= 0n && (months < 0 || nanos < 0n)) {
    return `-${duration(-months, -nanos)}`;
  }
  const time = nanos < 0n ? -nanos : nanos;
  const seconds = `${nanos < 0n ? "-" : ""}${time / NANOS}${fraction(time % NANOS)}`;
  const date = months === 0 ? "" : `${months}M`;
  return nanos === 0n && date !== "" ? `P${date}` : `P${date}T${seconds}S`;
}
