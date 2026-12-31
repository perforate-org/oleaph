/**
 * How typed values lie as bytes: the layout of `oleaph-data`'s `Value`.
 * Integers are decimal text, as Redis keeps them, so a counter's `add`
 * reads them.
 */

import { DecodeError } from "./decode-error.ts";
import { whole } from "./integer.ts";
import { checked, type StandardSchema } from "./schema.ts";

/** How values lie as bytes. */
export interface ValueLayout<T> {
  /** The bytes of `value`. */
  toBytes(value: T): Uint8Array;
  /** The value `bytes` hold. */
  fromBytes(bytes: Uint8Array): T;
}

const utf8 = new TextEncoder();
const fromUtf8 = new TextDecoder("utf-8", { fatal: true });

function decoded(bytes: Uint8Array, or: string): string {
  try {
    return fromUtf8.decode(bytes);
  } catch {
    throw new DecodeError(or);
  }
}

/** Bytes, as they are. */
export const bytes: ValueLayout<Uint8Array> = {
  toBytes: (value) => value.slice(),
  fromBytes: (value) => value.slice(),
};

/** Text, as UTF-8. */
export const text: ValueLayout<string> = {
  toBytes: (value) => utf8.encode(value),
  fromBytes: (value) => decoded(value, "not UTF-8"),
};

/** Nothing but that the key is there, as no bytes. */
export const empty: ValueLayout<true> = {
  toBytes: () => new Uint8Array(),
  fromBytes(value) {
    if (value.length !== 0) throw new DecodeError("something where there is to be nothing");
    return true;
  },
};

/** A truth, as `1` or `0`. */
export const bool: ValueLayout<boolean> = {
  toBytes: (value) => utf8.encode(value ? "1" : "0"),
  fromBytes(value) {
    const said = decoded(value, "neither true nor false");
    if (said === "1") return true;
    if (said === "0") return false;
    throw new DecodeError("neither true nor false");
  },
};

/**
 * Integers from `min` to `max` in decimal, which a shard can add to. `narrow`
 * is what a program knows one as.
 */
export class IntegerLayout<T> implements ValueLayout<T> {
  readonly min: bigint;
  readonly max: bigint;
  readonly narrow: (value: bigint) => T;

  constructor(width: number, signed: boolean, narrow: (value: bigint) => T) {
    const bits = BigInt(width * 8);
    this.min = signed ? -(1n << (bits - 1n)) : 0n;
    this.max = this.min + (1n << bits) - 1n;
    this.narrow = narrow;
  }

  #fits(value: bigint): boolean {
    return this.min <= value && value <= this.max;
  }

  toBytes(value: T): Uint8Array {
    const wide = whole(value as number | bigint);
    if (!this.#fits(wide)) {
      throw new RangeError(`${wide} is not from ${this.min} to ${this.max}`);
    }
    return utf8.encode(wide.toString());
  }

  fromBytes(bytes: Uint8Array): T {
    const said = decoded(bytes, "not an integer");
    const read = /^-?[0-9]+$/.test(said) ? BigInt(said) : undefined;
    if (read === undefined || !this.#fits(read) || read.toString() !== said) {
      throw new DecodeError("not an integer");
    }
    return this.narrow(read);
  }
}

const same = (value: bigint) => value;

export const u8 = new IntegerLayout(1, false, Number);
export const u16 = new IntegerLayout(2, false, Number);
export const u32 = new IntegerLayout(4, false, Number);
export const u64 = new IntegerLayout(8, false, same);
export const u128 = new IntegerLayout(16, false, same);
export const i8 = new IntegerLayout(1, true, Number);
export const i16 = new IntegerLayout(2, true, Number);
export const i32 = new IntegerLayout(4, true, Number);
export const i64 = new IntegerLayout(8, true, same);
export const i128 = new IntegerLayout(16, true, same);

/** What JSON can say, as its text. */
export const json: ValueLayout<unknown> = {
  toBytes(value) {
    const said = JSON.stringify(value) as string | undefined;
    if (said === undefined) {
      throw new TypeError(`JSON cannot say a value of type ${typeof value}`);
    }
    return utf8.encode(said);
  },
  fromBytes(value) {
    try {
      return JSON.parse(fromUtf8.decode(value));
    } catch {
      throw new DecodeError("not JSON");
    }
  },
};

/** What JSON can say and `schema` lets pass, as its text. */
export function checkedJson<T>(schema: StandardSchema<T>): ValueLayout<T> {
  const fromBytes = (value: Uint8Array) => checked(schema, json.fromBytes(value));
  return {
    toBytes(value) {
      const said = json.toBytes(value);
      try {
        // As it will be read: a schema may make another value of what it is given.
        fromBytes(said);
      } catch (error) {
        if (error instanceof DecodeError) {
          throw new TypeError(`its schema refuses the value: ${error.message}`, { cause: error.cause });
        }
        throw error;
      }
      return said;
    },
    fromBytes,
  };
}
