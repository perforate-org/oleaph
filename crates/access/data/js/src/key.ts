/**
 * How typed keys lie as bytes: the layout of `oleaph-data`'s `KeyPart`,
 * so a JS app, a Rust app and a client read each other's keys.
 *
 * Every part keeps its order as bytes and ends itself, so a tuple of parts
 * sorts as its parts do, one after another.
 */

import { Shape, whole } from "./integer.ts";
import { DecodeError } from "./decode-error.ts";
import { Writer } from "./frame.ts";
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

  /** The next byte. */
  byte(): number {
    const byte = this.#bytes[this.#at];
    if (byte === undefined) {
      throw new DecodeError("the key is cut short");
    }
    this.#at += 1;
    return byte;
  }

  /** The bytes up to the next `byte`, which is read past. */
  until(byte: number): Uint8Array {
    const at = this.#bytes.indexOf(byte, this.#at);
    if (at === -1) {
      throw new DecodeError("the key is cut short");
    }
    const before = this.#bytes.subarray(this.#at, at);
    this.#at = at + 1;
    return before;
  }

  /** The bytes that are left. */
  rest(): Uint8Array {
    return this.#bytes.subarray(this.#at);
  }

  /** Whether every byte was read. */
  get done(): boolean {
    return this.#at === this.#bytes.length;
  }
}

/** How keys lie as bytes. */
export interface KeyLayout<T> {
  /** Appends the bytes of `value` to `out`. */
  encode(value: T, out: Writer): void;
  /** The value `bytes` hold, all of them. */
  decode(bytes: Uint8Array): T;
  /** Appends the bytes that every key which starts with `start` does. */
  encodeStart(start: KeyStart<T>, out: Writer): void;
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
  put: (value: T, out: Writer) => void,
  read: (reader: Reader) => T,
  putStart: (start: KeyStart<T>, out: Writer) => void = (start, out) => put(start as T, out),
  decode: (bytes: Uint8Array) => T = (bytes) => only(bytes, read),
): PartLayout<T> {
  return { encode: put, encodeStart: putStart, read, decode };
}

/** What `read` reads of `bytes`, which hold nothing more. */
function only<T>(bytes: Uint8Array, read: (reader: Reader) => T): T {
  const reader = new Reader(bytes);
  const value = read(reader);
  if (!reader.done) {
    throw new DecodeError("more follows the key");
  }
  return value;
}

/** Appends `bytes`, escaping each zero and ending them. */
export function putEscaped(bytes: Uint8Array, out: Writer): void {
  putUnended(bytes, out);
  out.byte(ZERO).byte(END);
}

/** Appends `bytes`, escaping each zero: more may follow. */
function putUnended(bytes: Uint8Array, out: Writer): void {
  // Whole runs at a time: an app pays for each step an engine takes.
  let from = 0;
  for (let at = bytes.indexOf(ZERO); at !== -1; at = bytes.indexOf(ZERO, from)) {
    out.raw(bytes.subarray(from, at)).byte(ZERO).byte(ESCAPED_ZERO);
    from = at + 1;
  }
  out.raw(bytes.subarray(from));
}

/** Reads what {@link putEscaped} laid out: a view of the key, unless it holds a zero. */
export function readEscaped(reader: Reader): Uint8Array {
  let read: Writer | undefined;
  for (;;) {
    const run = reader.until(ZERO);
    const next = reader.byte();
    if (next === END) {
      return read === undefined ? run : read.raw(run).frame;
    }
    if (next !== ESCAPED_ZERO) {
      throw new DecodeError("a zero is not escaped");
    }
    read = (read ?? new Writer()).raw(run).byte(ZERO);
  }
}

const utf8 = new TextEncoder();
const fromUtf8 = new TextDecoder("utf-8", { fatal: true });

/** Nothing, as no bytes: the key of a map that holds one value. */
export const empty: PartLayout<true> = part(
  () => undefined,
  () => true,
);

/** Text, as UTF-8. */
export const text: PartLayout<string> = part(
  (value, out) => putEscaped(utf8.encode(value), out),
  (reader) => decoded(readEscaped(reader)),
  (start, out) => putUnended(utf8.encode(start), out),
  (bytes) => {
    // Without a reader where no zero is escaped, as each key of a range is.
    const end = bytes.length - 2;
    return bytes.indexOf(ZERO) === end && bytes[end + 1] === END
      ? decoded(bytes.subarray(0, end))
      : only(bytes, (reader) => decoded(readEscaped(reader)));
  },
);

/** The text that `bytes` spell. */
function decoded(bytes: Uint8Array): string {
  try {
    return fromUtf8.decode(bytes);
  } catch {
    throw new DecodeError("not UTF-8");
  }
}

/** Bytes. */
export const bytes: PartLayout<Uint8Array> = part(
  (value, out) => putEscaped(value, out),
  (reader) => readEscaped(reader).slice(),
  (start, out) => putUnended(start, out),
);

/** A truth: false before true. */
export const bool: PartLayout<boolean> = part(
  (value, out) => {
    out.byte(value ? 1 : 0);
  },
  (reader) => {
    const byte = reader.byte();
    if (byte === 0) return false;
    if (byte === 1) return true;
    throw new DecodeError("neither true nor false");
  },
);

/** An integer of `width` bytes, as {@link Shape.sorted} lays it out. */
function integer(width: number, signed: boolean): PartLayout<bigint> {
  const shape = new Shape(width, signed);
  return part(
    (value, out) => {
      out.raw(shape.sorted(value));
    },
    (reader) => shape.unsorted(reader.take(width)),
    undefined,
    // Without a reader, as each key of a range is decoded.
    (bytes) => {
      if (bytes.length !== width) {
        throw new DecodeError(`the key is ${bytes.length} bytes long, not ${width}`);
      }
      return shape.unsorted(bytes);
    },
  );
}

/** A narrower integer, as a JS number. */
function small(wide: PartLayout<bigint>): PartLayout<number> {
  return part(
    (value, out) => wide.encode(whole(value), out),
    (reader) => Number(wide.read(reader)),
    undefined,
    (bytes) => Number(wide.decode(bytes)),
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
    out.raw(value);
  },
  encodeStart(start, out) {
    out.raw(start);
  },
  decode(bytes) {
    return bytes.slice();
  },
};
