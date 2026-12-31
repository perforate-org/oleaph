/**
 * How the values of queries lie as bytes: as `leaph_gql`'s
 * `Value::to_binary_bytes` lays them, a tag for the type and then the value.
 */

import { type Reader, Writer } from "../frame.ts";
import { Decimal } from "./decimal.ts";
import { Float } from "./float.ts";
import { Json, putDocument, readDocument } from "./json.ts";
import { isTemporal, type TemporalValue } from "./named.ts";
import { Cidr, Inet, readBlock } from "./network.ts";
import { Tag } from "./tag.ts";
import { putDate, putTemporal, readTemporal } from "./temporal.ts";
import { Uuid } from "./uuid.ts";

/**
 * A value in the result of a query, by its type in GQL: an integer of up to
 * 32 bits and a float are a number, a wider integer a bigint, so that none
 * is rounded and what a column holds does not hang on how large it is; a
 * list is an array, and a record an object. A JSON document is what
 * `JSON.parse` makes of it, so its numbers are numbers, however large.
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
  | Uuid
  | Inet
  | Cidr
  | readonly QueryValue[]
  | { readonly [field: string]: QueryValue };

/**
 * A value to give a query as a parameter. A number is an integer if it is
 * integral and a float otherwise, a {@link Float} a float whichever it holds,
 * a bigint an integer of up to 256 bits, a `Date` a datetime, and an object a
 * record of its fields.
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
  | Float
  | TemporalValue
  | Uuid
  | Inet
  | Cidr
  | Json
  | readonly QueryParameter[]
  | { readonly [field: string]: QueryParameter };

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
    return putDate(out, value);
  }
  if (value instanceof Float) {
    return out.byte(Tag.float64).float(value.value);
  }
  if (isTemporal(value)) {
    return putTemporal(out, value);
  }
  if (value instanceof Decimal) {
    return putDecimal(out, value);
  }
  if (value instanceof Uuid) {
    return putBytes(out.byte(Tag.uuid), value.toBytes());
  }
  if (value instanceof Inet || value instanceof Cidr) {
    return putBytes(out.byte(value instanceof Inet ? Tag.inet : Tag.cidr), value.toBytes());
  }
  if (value instanceof Json) {
    return putDocument(out.byte(Tag.json), value.value);
  }
  if (isList(value)) {
    return value.reduce<Writer>(putParameter, out.byte(Tag.list).unsigned(value.length));
  }
  return putRecord(out, value as { readonly [field: string]: QueryParameter });
}

/** Lays out `bytes` as they are, of which there are as many as their tag says. */
const putBytes = (out: Writer, bytes: Uint8Array): Writer =>
  bytes.reduce<Writer>((laid, byte) => laid.byte(byte), out);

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
    case Tag.uuid:
      return Uuid.fromBytes(Uint8Array.from({ length: 16 }, () => read.byte()));
    case Tag.inet:
      return new Inet(...readBlock(() => read.byte()));
    case Tag.cidr:
      return new Cidr(...readBlock(() => read.byte()));
    case Tag.json:
      return readDocument(read);
    case Tag.list:
      return Array.from({ length: read.unsigned() }, () => readValue(read));
    case Tag.record:
      return Object.fromEntries(
        Array.from({ length: read.unsigned() }, () => [read.text(), readValue(read)]),
      );
    default:
      return readTemporal(read, tag);
  }
}
