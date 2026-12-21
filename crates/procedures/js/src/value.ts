/**
 * How typed values lie as bytes: the layout of `oleaph-data`'s `Value`.
 * Integers are decimal text, as Redis keeps them, so a counter's `add`
 * reads them.
 */

import { Malformed } from "./malformed.ts";

/** A type of value: how its values lie as bytes. */
export interface Value<T> {
  /** The bytes of `value`. */
  toBytes(value: T): Uint8Array;
  /** The value `bytes` hold. */
  fromBytes(bytes: Uint8Array): T;
}

/** A value an `add` may count with: an integer in decimal. */
export interface Counter<T> extends Value<T> {
  readonly counts: true;
}

const utf8 = new TextEncoder();
const fromUtf8 = new TextDecoder("utf-8", { fatal: true });

function decoded(bytes: Uint8Array, why: "utf8" | "integer" | "truth"): string {
  try {
    return fromUtf8.decode(bytes);
  } catch {
    throw new Malformed(why);
  }
}

/** Bytes, as they are. */
export const bytes: Value<Uint8Array> = {
  toBytes: (value) => value.slice(),
  fromBytes: (value) => value.slice(),
};

/** Text, as UTF-8. */
export const text: Value<string> = {
  toBytes: (value) => utf8.encode(value),
  fromBytes: (value) => decoded(value, "utf8"),
};

/** A truth, as `1` or `0`. */
export const bool: Value<boolean> = {
  toBytes: (value) => utf8.encode(value ? "1" : "0"),
  fromBytes(value) {
    const said = decoded(value, "truth");
    if (said === "1") return true;
    if (said === "0") return false;
    throw new Malformed("truth");
  },
};

/** An integer of 64 bits in decimal, between `least` and `most`. */
function decimal(least: bigint, most: bigint): Counter<bigint> {
  return {
    counts: true,
    toBytes(value) {
      if (value < least || value > most) {
        throw new RangeError(`${value} does not fit in 64 bits`);
      }
      return utf8.encode(value.toString());
    },
    fromBytes(value) {
      const said = decoded(value, "integer");
      if (!/^-?[0-9]+$/.test(said)) {
        throw new Malformed("integer");
      }
      const read = BigInt(said);
      if (read < least || read > most || read.toString() !== said) {
        throw new Malformed("integer");
      }
      return read;
    },
  };
}

/** A signed integer of 64 bits: the value a counter holds. */
export const i64: Counter<bigint> = decimal(-(1n << 63n), (1n << 63n) - 1n);

/** An unsigned integer of 64 bits. */
export const u64: Value<bigint> = decimal(0n, (1n << 64n) - 1n);
