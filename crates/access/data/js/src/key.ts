/**
 * How typed keys lie as bytes: the layout of `oleaph-data`'s `KeyPart`,
 * so a JS app, a Rust app and a client read each other's keys.
 *
 * Every part keeps its order as bytes and ends itself, so a tuple of parts
 * sorts as its parts do, one after another.
 */

import { type Shape, sorted, unsorted, whole } from "./integer.ts";
import { DecodeError } from "./decode-error.ts";
import { NodeId } from "./node.ts";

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
      throw new DecodeError("the key is cut short");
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

/** How keys lie as bytes. */
export interface KeyLayout<T> {
  /** Appends the bytes of `value` to `out`. */
  encode(value: T, out: number[]): void;
  /** The value `bytes` hold, all of them. */
  decode(bytes: Uint8Array): T;
  /** Appends the bytes that every key which starts with `start` does. */
  encodeStart(start: KeyStart<T>, out: number[]): void;
}

/** How keys lie that end themselves, so that they may be part of a tuple. */
export interface PartLayout<T> extends KeyLayout<T> {
  /** Reads one value from the front of `reader`. */
  read(reader: Reader): T;
}

/** What a key may start with: the start of text, or the first parts of a tuple. */
export type KeyStart<K> = K extends string | Uint8Array
  ? K
  : K extends readonly [...infer Rest, infer _Last]
    ? K | KeyStart<Rest>
    : K;

function part<T>(
  put: (value: T, out: number[]) => void,
  read: (reader: Reader) => T,
  putStart: (start: KeyStart<T>, out: number[]) => void = (start, out) => put(start as T, out),
): PartLayout<T> {
  return {
    encode: put,
    encodeStart: putStart,
    read,
    decode(bytes) {
      const reader = new Reader(bytes);
      const value = read(reader);
      if (!reader.done) {
        throw new DecodeError("more follows the key");
      }
      return value;
    },
  };
}

/** Appends `bytes`, escaping each zero and ending them. */
export function putEscaped(bytes: Uint8Array, out: number[]): void {
  putUnended(bytes, out);
  out.push(ZERO, END);
}

/** Appends `bytes`, escaping each zero: more may follow. */
function putUnended(bytes: Uint8Array, out: number[]): void {
  for (const byte of bytes) {
    if (byte === ZERO) {
      out.push(ZERO, ESCAPED_ZERO);
    } else {
      out.push(byte);
    }
  }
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
      throw new DecodeError("a zero is not escaped");
    }
  }
}

const utf8 = new TextEncoder();
const fromUtf8 = new TextDecoder("utf-8", { fatal: true });

/** Text, as UTF-8. */
export const text: PartLayout<string> = part(
  (value, out) => putEscaped(utf8.encode(value), out),
  (reader) => {
    try {
      return fromUtf8.decode(readEscaped(reader));
    } catch {
      throw new DecodeError("not UTF-8");
    }
  },
  (start, out) => putUnended(utf8.encode(start), out),
);

/** Bytes. */
export const bytes: PartLayout<Uint8Array> = part(
  (value, out) => putEscaped(value, out),
  readEscaped,
  (start, out) => putUnended(start, out),
);

/** A truth: false before true. */
export const bool: PartLayout<boolean> = part(
  (value, out) => {
    out.push(value ? 1 : 0);
  },
  (reader) => {
    const [byte] = reader.take(1);
    if (byte === 0) return false;
    if (byte === 1) return true;
    throw new DecodeError("neither true nor false");
  },
);

/** An integer of `width` bytes, as {@link sorted} lays it out. */
function integer(width: number, signed: boolean): PartLayout<bigint> {
  const shape: Shape = { width, signed };
  return part(
    (value, out) => {
      out.push(...sorted(value, shape));
    },
    (reader) => unsorted(reader.take(width), shape),
  );
}

/** A narrower integer, as a JS number. */
function small(wide: PartLayout<bigint>): PartLayout<number> {
  return part(
    (value, out) => wide.encode(whole(value), out),
    (reader) => Number(wide.read(reader)),
  );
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
 * A node of a graph: two zero bytes, which a later format may give meaning,
 * then its partition and its number there.
 */
export const nodeId: PartLayout<NodeId> = part(
  (value, out) => {
    u16.encode(0, out);
    u16.encode(NodeId.partition(value), out);
    u32.encode(NodeId.index(value), out);
  },
  (reader) => {
    if (u16.read(reader) !== 0) {
      throw new DecodeError("not a node");
    }
    return NodeId.at(u16.read(reader), u32.read(reader));
  },
);

/** The values of `parts`, one after another. */
export function tuple<T extends unknown[]>(
  ...parts: { [I in keyof T]: PartLayout<T[I]> }
): PartLayout<T> {
  return part(
    (values, out) => {
      if (values.length !== parts.length) {
        throw new RangeError(`${values.length} values are not ${parts.length}`);
      }
      parts.forEach((each, at) => each.encode(values[at], out));
    },
    (reader) => parts.map((each) => each.read(reader)) as T,
    (start, out) => {
      const values = start as readonly unknown[];
      if (values.length > parts.length) {
        throw new RangeError(`${values.length} values are more than ${parts.length}`);
      }
      values.forEach((value, at) => (parts[at] as PartLayout<unknown>).encode(value, out));
    },
  );
}

/** Bytes as they are, unescaped: a key of its own, never part of a tuple. */
export const raw: KeyLayout<Uint8Array> = {
  encode(value, out) {
    out.push(...value);
  },
  encodeStart(start, out) {
    out.push(...start);
  },
  decode(bytes) {
    return bytes.slice();
  },
};
