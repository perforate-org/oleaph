/**
 * How the values of queries lie as bytes: as `leaph_gql`'s
 * `Value::to_binary_bytes` lays them, a tag for the type and then the value.
 */

import { DecodeError } from "../decode-error.ts";
import { type Reader, Writer } from "../frame.ts";
import { TemporalValue } from "./temporal.ts";
import { Decimal } from "./decimal.ts";

/**
 * A value in the result of a query, by its type in GQL: an integer of up to
 * 32 bits and a float are a number, a wider integer a bigint, so that none
 * is rounded and what a column holds does not hang on how large it is; a
 * list is an array, and a record an object.
 */
export type QueryValue =
  | null
  | boolean
  | number
  | bigint
  | string
  | Uint8Array
  | Decimal
  | TemporalValue
  | readonly QueryValue[]
  | { readonly [field: string]: QueryValue };

/**
 * A value to give a query as a parameter. A number is an integer if it is
 * integral and a float otherwise, a bigint an integer of up to 256 bits, a
 * `Date` a datetime, and an object a record of its fields.
 */
export type QueryParameter =
  | null
  | boolean
  | number
  | bigint
  | string
  | Uint8Array
  | Date
  | Decimal
  | TemporalValue
  | readonly QueryParameter[]
  | { readonly [field: string]: QueryParameter };

/** The tag each type lies as. */
const Tag = {
  null: 0,
  bool: 1,
  int8: 2,
  int16: 3,
  int32: 4,
  int64: 5,
  int128: 6,
  int256: 7,
  uint8: 8,
  uint16: 9,
  uint32: 10,
  uint64: 11,
  uint128: 12,
  uint256: 13,
  float16: 14,
  float32: 15,
  float64: 16,
  decimal: 17,
  text: 18,
  bytes: 19,
  date: 20,
  time: 21,
  localTime: 22,
  farDatetime: 23,
  farLocalDatetime: 24,
  farZonedDatetime: 25,
  zonedTime: 26,
  duration: 27,
  list: 28,
  record: 30,
  datetime: 35,
  localDatetime: 36,
  zonedDatetime: 37,
} as const;

/** The integers a bigint may lie as, the narrower first. */
const WIDE = [
  { tag: Tag.int64, bits: 64, as: BigInt.asIntN },
  { tag: Tag.uint64, bits: 64, as: BigInt.asUintN },
  { tag: Tag.int128, bits: 128, as: BigInt.asIntN },
  { tag: Tag.uint128, bits: 128, as: BigInt.asUintN },
  { tag: Tag.int256, bits: 256, as: BigInt.asIntN },
  { tag: Tag.uint256, bits: 256, as: BigInt.asUintN },
] as const;

/** Lays out `value`, after its tag. */
export function putParameter(out: Writer, value: QueryParameter): Writer {
  switch (typeof value) {
    case "boolean":
      return out.byte(Tag.bool).byte(value ? 1 : 0);
    case "number":
      return Number.isSafeInteger(value) && !Object.is(value, -0)
        ? out.byte(Tag.int64).signed(BigInt(value))
        : out.byte(Tag.float64).float(value);
    case "bigint":
      return putInteger(out, value);
    case "string":
      return out.byte(Tag.text).text(value);
    case "object":
      return value === null ? out.byte(Tag.null) : putObject(out, value);
    default:
      throw new TypeError(`a query takes no ${typeof value}`);
  }
}

function putObject(out: Writer, value: Extract<QueryParameter, object>): Writer {
  if (value instanceof Uint8Array) {
    return out.byte(Tag.bytes).bytes(value);
  }
  if (value instanceof Date) {
    return putTemporal(out, TemporalValue.from(value));
  }
  if (value instanceof TemporalValue) {
    return putTemporal(out, value);
  }
  if (value instanceof Decimal) {
    return putDecimal(out, value);
  }
  if (isList(value)) {
    return value.reduce<Writer>(putParameter, out.byte(Tag.list).unsigned(value.length));
  }
  return putRecord(out, value);
}

/** Tells a list by its type as well: `Array.isArray` knows no readonly one. */
const isList = (value: object): value is readonly QueryParameter[] => Array.isArray(value);

/** Lays out a record of the fields of `value`. */
export function putRecord(out: Writer, value: { readonly [field: string]: QueryParameter }): Writer {
  const fields = Object.entries(value);
  return fields.reduce(
    (record, [name, field]) => putParameter(record.text(name), field),
    out.byte(Tag.record).unsigned(fields.length),
  );
}

function putInteger(out: Writer, value: bigint): Writer {
  const fits = WIDE.find(({ bits, as }) => as(bits, value) === value);
  if (fits === undefined) {
    throw new RangeError(`${value} does not fit in 256 bits`);
  }
  out.byte(fits.tag);
  for (let shift = 0; shift < fits.bits; shift += 64) {
    out.signed(BigInt.asIntN(64, value >> BigInt(shift)));
  }
  return out;
}

/** The bit of a decimal's first byte that says it is negative. */
const NEGATIVE = 0x80;
/** What the last three bits say when the scale is in the next byte. */
const SCALE_NEXT = 7;

/**
 * Lays out a decimal: a byte of its sign, of how many bytes its units take
 * less one, and of its scale if that is below 7, which is in a byte of its
 * own otherwise; then the units, the lowest byte first. Each number lies one
 * way only, without zeros at the end.
 */
function putDecimal(out: Writer, value: Decimal): Writer {
  const { units, scale } = value.shortest();
  const magnitude = units < 0n ? -units : units;
  const laid = [Number(magnitude & 0xffn)];
  for (let rest = magnitude >> 8n; rest > 0n; rest >>= 8n) {
    laid.push(Number(rest & 0xffn));
  }
  const head = (units < 0n ? NEGATIVE : 0) | ((laid.length - 1) << 3);
  out.byte(Tag.decimal).byte(head | Math.min(scale, SCALE_NEXT));
  if (scale >= SCALE_NEXT) out.byte(scale);
  return laid.reduce((to, byte) => to.byte(byte), out);
}

function readDecimal(read: Reader): Decimal {
  const head = read.byte();
  const near = head & SCALE_NEXT;
  const scale = near === SCALE_NEXT ? read.byte() : near;
  const length = ((head >> 3) & 0xf) + 1;
  let magnitude = 0n;
  for (let at = 0; at < length; at += 1) {
    magnitude |= BigInt(read.byte()) << BigInt(8 * at);
  }
  return new Decimal(head & NEGATIVE ? -magnitude : magnitude, scale);
}

/** How many nanoseconds a second has. */
const NANOS = 1_000_000_000n;

/** The seconds since 1970 began, and the nanoseconds past them. */
type Moment = { readonly seconds: bigint; readonly nanos: number };

/**
 * Lays out a moment: nanoseconds in 8 bytes after the tag `near`, or, where
 * they do not reach, seconds and nanoseconds in 12 after the tag `far`. A
 * shard takes no moment in 12 bytes that 8 hold.
 */
function putMoment(out: Writer, { seconds, nanos }: Moment, near: number, far: number): Writer {
  if (!(nanos >= 0 && BigInt(nanos) < NANOS)) {
    throw new RangeError(`a datetime's nanoseconds are less than a second, not ${nanos}`);
  }
  const whole = seconds * NANOS + BigInt(nanos);
  return BigInt.asIntN(64, whole) === whole
    ? out.byte(near).signed(whole)
    : out.byte(far).signed(seconds).unsigned(nanos);
}

/** The moment after a tag that says it has 8 bytes. */
function nearMoment(read: Reader): Moment {
  const whole = read.signed();
  const nanos = ((whole % NANOS) + NANOS) % NANOS;
  return { seconds: (whole - nanos) / NANOS, nanos: Number(nanos) };
}

/** The moment after a tag that says it has 12. */
function farMoment(read: Reader): Moment {
  return { seconds: read.signed(), nanos: read.unsigned() };
}

function putTemporal(out: Writer, { parts }: TemporalValue): Writer {
  switch (parts.kind) {
    case "date":
      return out.byte(Tag.date).unsigned(parts.days);
    case "time":
      return out.byte(Tag.time).signed(parts.nanos);
    case "local-time":
      return out.byte(Tag.localTime).signed(parts.nanos);
    case "datetime":
      return putMoment(out, parts, Tag.datetime, Tag.farDatetime);
    case "local-datetime":
      return putMoment(out, parts, Tag.localDatetime, Tag.farLocalDatetime);
    case "zoned-datetime":
      return putMoment(out, parts, Tag.zonedDatetime, Tag.farZonedDatetime).unsigned(parts.offset);
    case "zoned-time":
      return out.byte(Tag.zonedTime).signed(parts.nanos).unsigned(parts.offset);
    case "duration":
      return out.byte(Tag.duration).unsigned(parts.months).signed(parts.nanos);
  }
}

/** The value `read` is at. */
export function readValue(read: Reader): QueryValue {
  const tag = read.byte();
  switch (tag) {
    case Tag.null:
      return null;
    case Tag.bool:
      return read.byte() !== 0;
    case Tag.int8:
      return read.small(1);
    case Tag.int16:
      return read.small(2);
    case Tag.int32:
      return read.small(4);
    case Tag.int64:
      return read.signed();
    case Tag.int128:
      return read.signed(128);
    case Tag.int256:
      return read.signed(256);
    case Tag.uint8:
      return read.byte();
    case Tag.uint16:
      return read.short();
    case Tag.uint32:
      return read.unsigned();
    case Tag.uint64:
      return read.long();
    case Tag.uint128:
      return read.long(128);
    case Tag.uint256:
      return read.long(256);
    case Tag.float16:
      return read.float(2);
    case Tag.float32:
      return read.float(4);
    case Tag.float64:
      return read.float(8);
    case Tag.decimal:
      return readDecimal(read);
    case Tag.text:
      return read.text();
    case Tag.bytes:
      return read.bytes().slice();
    case Tag.list:
      return Array.from({ length: read.unsigned() }, () => readValue(read));
    case Tag.record:
      return Object.fromEntries(
        Array.from({ length: read.unsigned() }, () => [read.text(), readValue(read)]),
      );
    default:
      return new TemporalValue(temporalParts(read, tag));
  }
}

function temporalParts(read: Reader, tag: number): TemporalValue["parts"] {
  switch (tag) {
    case Tag.date:
      return { kind: "date", days: read.small(4) };
    case Tag.time:
      return { kind: "time", nanos: read.long() };
    case Tag.localTime:
      return { kind: "local-time", nanos: read.long() };
    case Tag.datetime:
      return { kind: "datetime", ...nearMoment(read) };
    case Tag.farDatetime:
      return { kind: "datetime", ...farMoment(read) };
    case Tag.localDatetime:
      return { kind: "local-datetime", ...nearMoment(read) };
    case Tag.farLocalDatetime:
      return { kind: "local-datetime", ...farMoment(read) };
    case Tag.zonedDatetime:
      return { kind: "zoned-datetime", ...nearMoment(read), offset: read.small(4) };
    case Tag.farZonedDatetime:
      return { kind: "zoned-datetime", ...farMoment(read), offset: read.small(4) };
    case Tag.zonedTime:
      return { kind: "zoned-time", nanos: read.long(), offset: read.small(4) };
    case Tag.duration:
      return { kind: "duration", months: read.small(4), nanos: read.signed() };
    default:
      throw new DecodeError(`a value of a type unknown here, ${tag}`);
  }
}
