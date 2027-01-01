/** How dates, times and durations lie, which are of `Temporal` in JavaScript. */

import type { Temporal } from "temporal-polyfill";

import { DecodeError } from "../decode-error.ts";
import type { Reader, Writer } from "../frame.ts";
import { temporal } from "./engine.ts";
import { isNamed, nameOf, type TemporalValue } from "./named.ts";
import { Tag } from "./tag.ts";
import { secondsAhead, writtenOffset, ZonedTime } from "./zoned-time.ts";

const MICRO = 1000n;
const MILLI = 1000n * MICRO;
const SECOND = 1000n * MILLI;
const MINUTE = 60n * SECOND;
const HOUR = 60n * MINUTE;
const DAY = 24n * HOUR;

/** The days of 400 years, after which the calendar repeats. */
const DAYS_OF_400_YEARS = 146_097;
const WRITTEN_DAY = /^([+-]?\d+)-(\d\d)-(\d\d)/;

/** Lays out `value`, a date, a time or a duration, after its tag. */
export function putTemporal(out: Writer, value: object): Writer {
  if (isNamed(value, "Temporal.PlainDate")) {
    return out.byte(Tag.date).unsigned(Number(daysTo(value)));
  }
  if (isNamed(value, "Temporal.PlainTime")) {
    return out.byte(Tag.localTime).signed(ofDay(value));
  }
  if (isNamed(value, "ZonedTime")) {
    return putZonedTime(out, value);
  }
  if (isNamed(value, "Temporal.Instant")) {
    return putMoment(out, value.epochNanoseconds, Tag.datetime, Tag.farDatetime);
  }
  if (isNamed(value, "Temporal.PlainDateTime")) {
    const shown = daysTo(value) * DAY + ofDay(value);
    return putMoment(out, shown, Tag.localDatetime, Tag.farLocalDatetime);
  }
  if (isNamed(value, "Temporal.ZonedDateTime")) {
    const { epochNanoseconds } = value;
    return putMoment(out, epochNanoseconds, Tag.zonedDatetime, Tag.farZonedDatetime).unsigned(
      offsetOf(value),
    );
  }
  if (isNamed(value, "Temporal.Duration")) {
    return putDuration(out, value);
  }
  throw new TypeError(`a query takes no ${nameOf(value)}`);
}

/** Lays out a time at an offset after its tag. */
function putZonedTime(out: Writer, { time, offset }: ZonedTime): Writer {
  return offset === "Z"
    ? out.byte(Tag.time).signed(ofDay(time))
    : out.byte(Tag.zonedTime).signed(ofDay(time)).unsigned(secondsAhead(offset));
}

/** Lays out the moment that `date` is. */
export function putDate(out: Writer, date: Date): Writer {
  return putMoment(out, BigInt(date.getTime()) * MILLI, Tag.datetime, Tag.farDatetime);
}

/**
 * Lays out `nanos` since 1970 began: in 8 bytes after the tag `near`, or,
 * where they do not reach, as seconds and nanoseconds in 12 after the tag
 * `far`. A shard takes no moment in 12 bytes that 8 hold.
 */
function putMoment(out: Writer, nanos: bigint, near: number, far: number): Writer {
  if (BigInt.asIntN(64, nanos) === nanos) {
    return out.byte(near).signed(nanos);
  }
  const past = ((nanos % SECOND) + SECOND) % SECOND;
  return out.byte(far).signed((nanos - past) / SECOND).unsigned(Number(past));
}

/** The days from 1970 on to the day of `date`, whatever its calendar and its polyfill. */
function daysTo(date: Temporal.PlainDate | Temporal.PlainDateTime): bigint {
  const written = WRITTEN_DAY.exec(date.toString({ calendarName: "never" })) ?? [];
  const [year = 0, month = 1, day = 1] = written.slice(1).map(Number);
  // `Date` ends a day before `Temporal` does, and has its own idea of the year 1.
  const turns = Math.floor((year - 1970) / 400);
  const days = Date.UTC(year - turns * 400, month - 1, day) / 86_400_000;
  return BigInt(days + turns * DAYS_OF_400_YEARS);
}

/** The nanoseconds from midnight to what a clock shows. */
function ofDay(clock: Temporal.PlainTime | Temporal.PlainDateTime): bigint {
  return (
    BigInt(clock.hour) * HOUR +
    BigInt(clock.minute) * MINUTE +
    BigInt(clock.second) * SECOND +
    BigInt(clock.millisecond) * MILLI +
    BigInt(clock.microsecond) * MICRO +
    BigInt(clock.nanosecond)
  );
}

/** The seconds that the clocks of `zoned` are ahead of UTC then. */
function offsetOf(zoned: Temporal.ZonedDateTime): number {
  const nanos = zoned.offsetNanoseconds;
  // As a zone on its own, an offset has minutes: with seconds, as some zones
  // had before 1970, no `ZonedDateTime` could be read back.
  if (nanos % Number(MINUTE) !== 0) {
    throw new RangeError(`the offset ${zoned.offset} is not of whole minutes: send an Instant`);
  }
  return nanos / Number(SECOND);
}

/** Lays out `duration` as GQL counts it: a day is 24 hours, and a year 12 months. */
function putDuration(out: Writer, duration: Temporal.Duration): Writer {
  const months = BigInt(duration.years) * 12n + BigInt(duration.months);
  const nanos =
    (BigInt(duration.weeks) * 7n + BigInt(duration.days)) * DAY +
    BigInt(duration.hours) * HOUR +
    BigInt(duration.minutes) * MINUTE +
    BigInt(duration.seconds) * SECOND +
    BigInt(duration.milliseconds) * MILLI +
    BigInt(duration.microseconds) * MICRO +
    BigInt(duration.nanoseconds);
  if (BigInt.asIntN(32, months) !== months || BigInt.asIntN(64, nanos) !== nanos) {
    throw new RangeError(`${duration} is longer than a duration of GQL may be`);
  }
  return out.byte(Tag.duration).unsigned(Number(months)).signed(nanos);
}

/** The value after `tag`, which is that of a date, a time or a duration. */
export function readTemporal(read: Reader, tag: number): TemporalValue {
  switch (tag) {
    case Tag.date:
      return held("a date", dayAfter(BigInt(read.small(4))));
    case Tag.localTime:
      return shownBy(read.long());
    case Tag.time:
      return new ZonedTime(shownBy(read.long()), "Z");
    case Tag.zonedTime: {
      const [time, offset] = [shownBy(read.long()), writtenOffset(read.small(4))];
      return held("a zoned time", () => new ZonedTime(time, offset));
    }
    case Tag.datetime:
      return temporal().Instant.fromEpochNanoseconds(read.signed());
    case Tag.farDatetime: {
      const nanos = farMoment(read);
      return held("a datetime", () => temporal().Instant.fromEpochNanoseconds(nanos));
    }
    case Tag.localDatetime:
      return localDatetime(read.signed());
    case Tag.farLocalDatetime:
      return localDatetime(farMoment(read));
    case Tag.zonedDatetime:
      return zonedDatetime(read.signed(), read.small(4));
    case Tag.farZonedDatetime:
      return zonedDatetime(farMoment(read), read.small(4));
    case Tag.duration:
      return readDuration(read.small(4), read.signed());
    default:
      throw new DecodeError(`a value of a type unknown here, ${tag}`);
  }
}

/** What `make` makes, or why `Temporal` does not hold `what`. */
function held<T>(what: string, make: () => T): T {
  try {
    return make();
  } catch (error) {
    if (!(error instanceof RangeError)) throw error;
    const why = `${what} is past what Temporal holds: CAST(... AS STRING) has the query answer its text`;
    throw new DecodeError(why, { cause: error });
  }
}

/** The nanoseconds since 1970 began of a moment in 12 bytes. */
const farMoment = (read: Reader): bigint => read.signed() * SECOND + BigInt(read.unsigned());

const dayAfter = (days: bigint) => (): Temporal.PlainDate => 
  new (temporal().PlainDate)(1970, 1, 1).add({ days: Number(days) });

/** What a clock shows `nanos` after midnight. */
function shownBy(nanos: bigint): Temporal.PlainTime {
  return new (temporal().PlainTime)(
    Number(nanos / HOUR),
    Number((nanos / MINUTE) % 60n),
    Number((nanos / SECOND) % 60n),
    Number((nanos / MILLI) % 1000n),
    Number((nanos / MICRO) % 1000n),
    Number(nanos % 1000n),
  );
}

function localDatetime(nanos: bigint): Temporal.PlainDateTime {
  const clock = ((nanos % DAY) + DAY) % DAY;
  return held("a local datetime", () =>
    dayAfter((nanos - clock) / DAY)().toPlainDateTime(shownBy(clock)),
  );
}

function zonedDatetime(nanos: bigint, offset: number): Temporal.ZonedDateTime {
  return held("a zoned datetime", () =>
    temporal().Instant.fromEpochNanoseconds(nanos).toZonedDateTimeISO(writtenOffset(offset)),
  );
}

/** A duration in hours at most: a day of `Temporal` may have 23 of them or 25. */
function readDuration(months: number, nanos: bigint): Temporal.Duration {
  return held("a duration with parts of both signs", () =>
    temporal().Duration.from({
      months,
      hours: Number(nanos / HOUR),
      minutes: Number((nanos / MINUTE) % 60n),
      seconds: Number((nanos / SECOND) % 60n),
      milliseconds: Number((nanos / MILLI) % 1000n),
      microseconds: Number((nanos / MICRO) % 1000n),
      nanoseconds: Number(nanos % 1000n),
    }),
  );
}
