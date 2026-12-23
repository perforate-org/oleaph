/**
 * How typed keys lie as bytes: the layout of `oleaph-data`'s `KeyPart`,
 * so a JS app, a Rust app and a client read each other's keys.
 *
 * Every part keeps its order as bytes and ends itself, so a tuple of parts
 * sorts as its parts do, one after another.
 */

import { Malformed } from "./malformed.ts";

const ZERO = 0x00;
const ESCAPED_ZERO = 0xff;
const END = 0x01;

/** The bytes of a key being read, from the front. */
export class Reader {
  #bytes: Uint8Array;
  #at = 0;

  constructor(bytes: Uint8Array) {
    this.#bytes = bytes;
  }

  /** The next `count` bytes. */
  take(count: number): Uint8Array {
    if (this.#at + count > this.#bytes.length) {
      throw new Malformed("truncated");
    }
    const taken = this.#bytes.subarray(this.#at, this.#at + count);
    this.#at += count;
    return taken;
  }

  /** Whether every byte was read. */
  get done(): boolean {
    return this.#at === this.#bytes.length;
  }
}

/** A type of key: how its values lie as bytes. */
export interface Key<T> {
  /** Appends the bytes of `value` to `out`. */
  encode(value: T, out: number[]): void;
  /** The value `bytes` hold, all of them. */
  decode(bytes: Uint8Array): T;
}

/** A type of key that ends itself, so it may be part of a tuple. */
export interface KeyPart<T> extends Key<T> {
  /** Reads one value from the front of `reader`. */
  read(reader: Reader): T;
}

function part<T>(put: (value: T, out: number[]) => void, read: (reader: Reader) => T): KeyPart<T> {
  return {
    encode: put,
    read,
    decode(bytes) {
      const reader = new Reader(bytes);
      const value = read(reader);
      if (!reader.done) {
        throw new Malformed("trailing");
      }
      return value;
    },
  };
}

/** Appends `bytes`, escaping each zero and ending them. */
export function putEscaped(bytes: Uint8Array, out: number[]): void {
  for (const byte of bytes) {
    if (byte === ZERO) {
      out.push(ZERO, ESCAPED_ZERO);
    } else {
      out.push(byte);
    }
  }
  out.push(ZERO, END);
}

function readEscaped(reader: Reader): Uint8Array {
  const bytes: number[] = [];
  for (;;) {
    const [byte] = reader.take(1);
    if (byte !== ZERO) {
      bytes.push(byte as number);
      continue;
    }
    const [next] = reader.take(1);
    if (next === ESCAPED_ZERO) {
      bytes.push(ZERO);
    } else if (next === END) {
      return Uint8Array.from(bytes);
    } else {
      throw new Malformed("escape");
    }
  }
}

const utf8 = new TextEncoder();
const fromUtf8 = new TextDecoder("utf-8", { fatal: true });

/** Text, as UTF-8. */
export const text: KeyPart<string> = part(
  (value, out) => putEscaped(utf8.encode(value), out),
  (reader) => {
    try {
      return fromUtf8.decode(readEscaped(reader));
    } catch {
      throw new Malformed("utf8");
    }
  },
);

/** Bytes. */
export const bytes: KeyPart<Uint8Array> = part(
  (value, out) => putEscaped(value, out),
  readEscaped,
);

/** A truth: false before true. */
export const bool: KeyPart<boolean> = part(
  (value, out) => {
    out.push(value ? 1 : 0);
  },
  (reader) => {
    const [byte] = reader.take(1);
    if (byte === 0) return false;
    if (byte === 1) return true;
    throw new Malformed("truth");
  },
);

/** An integer of `width` bytes, big-endian, its sign bit flipped when signed. */
function integer(width: number, signed: boolean): KeyPart<bigint> {
  const bits = BigInt(width * 8);
  const least = signed ? -(1n << (bits - 1n)) : 0n;
  const most = signed ? (1n << (bits - 1n)) - 1n : (1n << bits) - 1n;
  const offset = signed ? 1n << (bits - 1n) : 0n;
  return part(
    (value, out) => {
      if (value < least || value > most) {
        throw new RangeError(`${value} does not fit in ${width * 8} bits`);
      }
      let shifted = value + offset;
      const bytes = new Array<number>(width);
      for (let at = width - 1; at >= 0; at -= 1) {
        bytes[at] = Number(shifted & 0xffn);
        shifted >>= 8n;
      }
      out.push(...bytes);
    },
    (reader) => {
      let value = 0n;
      for (const byte of reader.take(width)) {
        value = (value << 8n) | BigInt(byte);
      }
      return value - offset;
    },
  );
}

/** A narrower integer, as a JS number. */
function small(wide: KeyPart<bigint>): KeyPart<number> {
  return part(
    (value, out) => {
      if (!Number.isInteger(value)) {
        throw new RangeError(`${value} is no integer`);
      }
      wide.encode(BigInt(value), out);
    },
    (reader) => Number(wide.read(reader)),
  );
}

export const u8 = small(integer(1, false));
export const u16 = small(integer(2, false));
export const u32 = small(integer(4, false));
export const u64 = integer(8, false);
export const i8 = small(integer(1, true));
export const i16 = small(integer(2, true));
export const i32 = small(integer(4, true));
export const i64 = integer(8, true);

/** The values of `parts`, one after another. */
export function tuple<T extends unknown[]>(
  ...parts: { [I in keyof T]: KeyPart<T[I]> }
): KeyPart<T> {
  return part(
    (values, out) => {
      parts.forEach((each, at) => each.encode(values[at], out));
    },
    (reader) => parts.map((each) => each.read(reader)) as T,
  );
}

/** Bytes as they are, unescaped: a key of its own, never part of a tuple. */
export const raw: Key<Uint8Array> = {
  encode(value, out) {
    out.push(...value);
  },
  decode(bytes) {
    return bytes.slice();
  },
};
