/** Dates, times and durations, as a query tells them apart. */

/** How many nanoseconds a millisecond and a second have. */
const PER_MILLI = 1_000_000;
const MILLIS = 1000;

/**
 * What a date, a time or a duration is made of. `"local"` ones say what a
 * clock shows, not where; `offset` is how many seconds a zone is ahead of
 * UTC; and `days` and `seconds` count from the start of 1970.
 */
export type ChronoParts =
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
 * A date, a time or a duration in a query's parameters or its answer, to
 * the nanosecond. A `Date` will do as a parameter that is a datetime.
 */
export class Chrono {
  readonly parts: ChronoParts;

  constructor(parts: ChronoParts) {
    this.parts = parts;
  }

  /** The datetime that `date` is. */
  static from(date: Date): Chrono {
    const millis = date.getTime();
    if (Number.isNaN(millis)) {
      throw new RangeError("an invalid date");
    }
    const seconds = Math.floor(millis / MILLIS);
    const nanos = (millis - seconds * MILLIS) * PER_MILLI;
    return new Chrono({ kind: "datetime", seconds: BigInt(seconds), nanos });
  }

  /**
   * The moment a datetime, or one of a zone, is, to the millisecond before
   * it, or midnight UTC of a date; nothing for what is no moment.
   */
  toDate(): Date | undefined {
    const { parts } = this;
    switch (parts.kind) {
      case "date":
        return new Date(parts.days * 86_400 * MILLIS);
      case "datetime":
      case "zoned-datetime":
        return new Date(Number(parts.seconds) * MILLIS + Math.floor(parts.nanos / PER_MILLI));
      default:
        return undefined;
    }
  }
}
