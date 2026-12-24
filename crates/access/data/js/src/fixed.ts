/**
 * Values of a fixed width, as a graph keeps them at its nodes and edges: the
 * layout of `lara_graph::Value`. A graph keeps what each is beside its
 * width, so none is read as another type of the same width.
 */

import { type Shape, sorted, unsorted, whole } from "./integer.ts";
import { DecodeError } from "./decode-error.ts";

/** What values are, whatever their width. */
export type Kind = "raw" | "bool" | "unsigned" | "signed" | "float";

/** A type of value of a fixed width. */
export interface Fixed<T> {
  readonly kind: Kind;
  /** How many bytes each value takes. */
  readonly width: number;
  /** The bytes an edge carries `value` as. */
  toBytes(value: T): Uint8Array;
  /** The value an edge carries as `bytes`. */
  fromBytes(bytes: Uint8Array): T;
  /** The bytes a node has `value` as, which sort as the values do. */
  toSortable(value: T): Uint8Array;
  /** The value a node has as `bytes`. */
  fromSortable(bytes: Uint8Array): T;
}

/** The bit that tells a negative number, in the byte that holds it. */
const SIGN = 0x80;

/** An integer: little-endian at an edge, as {@link sorted} at a node. */
function integer(width: number, signed: boolean): Fixed<bigint> {
  const shape: Shape = { width, signed };
  /** Flips the sign, which is in the last byte, if there is one. */
  const flipped = (bytes: Uint8Array) => {
    if (signed) bytes[width - 1] = (bytes[width - 1] as number) ^ SIGN;
    return bytes;
  };
  return {
    kind: signed ? "signed" : "unsigned",
    width,
    toBytes: (value) => flipped(Uint8Array.from(sorted(value, shape).reverse())),
    fromBytes: (bytes) => unsorted(flipped(bytes.slice()).reverse(), shape),
    toSortable: (value) => Uint8Array.from(sorted(value, shape)),
    fromSortable: (bytes) => unsorted(bytes, shape),
  };
}

/** A narrower integer, as a JS number. */
function small(wide: Fixed<bigint>): Fixed<number> {
  return {
    kind: wide.kind,
    width: wide.width,
    toBytes: (value) => wide.toBytes(whole(value)),
    fromBytes: (bytes) => Number(wide.fromBytes(bytes)),
    toSortable: (value) => wide.toSortable(whole(value)),
    fromSortable: (bytes) => Number(wide.fromSortable(bytes)),
  };
}

export const u8 = small(integer(1, false));
export const u16 = small(integer(2, false));
export const u32 = small(integer(4, false));
export const u64 = integer(8, false);
export const u128 = integer(16, false);
export const i8 = small(integer(1, true));
export const i16 = small(integer(2, true));
export const i32 = small(integer(4, true));
export const i64 = integer(8, true);
export const i128 = integer(16, true);

/**
 * A float: little-endian at an edge. At a node the most significant byte is
 * first, with the sign flipped, and with it every other bit of a negative
 * number, so that a lesser number has lesser bytes.
 */
function float(width: 4 | 8): Fixed<number> {
  const LITTLE = true;
  const toBytes = (value: number) => {
    const bytes = new Uint8Array(width);
    const view = new DataView(bytes.buffer);
    if (width === 4) view.setFloat32(0, value, LITTLE);
    else view.setFloat64(0, value, LITTLE);
    return bytes;
  };
  const fromBytes = (bytes: Uint8Array) => {
    const view = new DataView(bytes.buffer, bytes.byteOffset, width);
    return width === 4 ? view.getFloat32(0, LITTLE) : view.getFloat64(0, LITTLE);
  };
  return {
    kind: "float",
    width,
    toBytes,
    fromBytes,
    toSortable(value) {
      const bytes = toBytes(value).reverse();
      const negative = (bytes[0] as number) >= SIGN;
      return bytes.map((byte, at) => (negative ? byte ^ 0xff : at === 0 ? byte ^ SIGN : byte));
    },
    fromSortable(bytes) {
      const negative = (bytes[0] as number) < SIGN;
      const bits = bytes.map((byte, at) =>
        negative ? byte ^ 0xff : at === 0 ? byte ^ SIGN : byte,
      );
      return fromBytes(bits.reverse());
    },
  };
}

/** A float of 32 bits: a number is rounded to the nearest. */
export const f32 = float(4);
export const f64 = float(8);

/** A type whose values a node and an edge keep as the same bytes. */
function alike<T>(
  kind: Kind,
  width: number,
  toBytes: (value: T) => Uint8Array,
  fromBytes: (bytes: Uint8Array) => T,
): Fixed<T> {
  return { kind, width, toBytes, fromBytes, toSortable: toBytes, fromSortable: fromBytes };
}

/** A truth: false before true. */
export const bool: Fixed<boolean> = alike(
  "bool",
  1,
  (value) => Uint8Array.of(value ? 1 : 0),
  (bytes) => {
    if (bytes[0] === 0) return false;
    if (bytes[0] === 1) return true;
    throw new DecodeError("neither true nor false");
  },
);

/**
 * `width` bytes as they are. A property is 1 to 16 bytes wide, and what an
 * edge carries 1 to 16, 20, 24, 28 or 32.
 */
export function bytes(width: number): Fixed<Uint8Array> {
  const checked = (value: Uint8Array) => {
    if (value.length !== width) {
      throw new RangeError(`${value.length} bytes are not ${width}`);
    }
    return value.slice();
  };
  return alike("raw", width, checked, (value) => value.slice());
}
