/**
 * Bytes laid out one after another, and read back: how what is asked of the
 * database crosses to its Rust side, and what it answers comes back.
 */

import type { NodeId } from "./node.ts";

/** How many numbers the lower half of an integer of 64 bits holds. */
const HALF = 2 ** 32;

/** Lengths and integers are little-endian. */
const LITTLE = true;

/** How many bytes a frame starts out with room for. */
const ROOM = 256;

const TO_UTF8 = new TextEncoder();
const UTF8 = new TextDecoder();

/** Lays bytes out one after another. */
export class Writer {
  #bytes = new Uint8Array(ROOM);
  #view = new DataView(this.#bytes.buffer);
  #length = 0;

  /** Where the next `length` bytes go. */
  #place(length: number): number {
    const at = this.#length;
    const end = at + length;
    if (end > this.#bytes.length) {
      const grown = new Uint8Array(Math.max(end, this.#bytes.length * 2));
      grown.set(this.#bytes.subarray(0, at));
      this.#bytes = grown;
      this.#view = new DataView(grown.buffer);
    }
    this.#length = end;
    return at;
  }

  byte(value: number): this {
    const at = this.#place(1);
    this.#bytes[at] = value;
    return this;
  }

  /** Bytes after their length, as `oleaph_codec::put_bytes` lays them. */
  bytes(value: Uint8Array): this {
    const at = this.#place(4 + value.length);
    this.#view.setUint32(at, value.length, LITTLE);
    this.#bytes.set(value, at + 4);
    return this;
  }

  /** What `write` appends, after its length. */
  sized(write: () => void): this {
    const at = this.#place(4);
    write();
    this.#view.setUint32(at, this.#length - at - 4, LITTLE);
    return this;
  }

  /** Bytes as they are. */
  raw(value: ArrayLike<number>): this {
    const at = this.#place(value.length);
    this.#bytes.set(value, at);
    return this;
  }

  /** An unsigned integer of 32 bits. */
  unsigned(value: number): this {
    const at = this.#place(4);
    this.#view.setUint32(at, value, LITTLE);
    return this;
  }

  /** A node, as an integer of 64 bits. */
  node(value: NodeId): this {
    return this.unsigned(value % HALF).unsigned(Math.floor(value / HALF));
  }

  /** A signed integer of 64 bits. */
  signed(value: bigint): this {
    if (BigInt.asIntN(64, value) !== value) {
      throw new RangeError(`${value} does not fit in 64 bits`);
    }
    const at = this.#place(8);
    this.#view.setBigInt64(at, value, LITTLE);
    return this;
  }

  /** A float of 64 bits. */
  float(value: number): this {
    const at = this.#place(8);
    this.#view.setFloat64(at, value, LITTLE);
    return this;
  }

  /** Text, as {@link Writer.bytes} lays its UTF-8. */
  text(value: string): this {
    return this.bytes(TO_UTF8.encode(value));
  }

  /** Lays bytes out anew, in the same room: what {@link frame} gave is written over. */
  clear(): this {
    this.#length = 0;
    return this;
  }

  /** What was laid out so far. */
  get frame(): Uint8Array {
    return this.#bytes.subarray(0, this.#length);
  }
}

/** Reads bytes in the order they were laid out. */
export class Reader {
  readonly #bytes: Uint8Array;
  readonly #view: DataView;
  #at = 0;

  constructor(frame: Uint8Array) {
    // A plain array, so that what is sliced off it is a copy: a `Buffer`'s
    // `slice` is not.
    this.#bytes = new Uint8Array(frame.buffer, frame.byteOffset, frame.length);
    this.#view = new DataView(frame.buffer, frame.byteOffset, frame.length);
  }

  /** Whether bytes are left. */
  get more(): boolean {
    return this.#at < this.#bytes.length;
  }

  /** The next byte, which stays to be read, if there is any. */
  get next(): number | undefined {
    return this.#bytes[this.#at];
  }

  /** Bytes after their length: a view of the frame. */
  bytes(): Uint8Array {
    const start = this.#at + 4;
    const end = start + this.#view.getUint32(this.#at, LITTLE);
    this.#at = end;
    return this.#bytes.subarray(start, end);
  }

  /** What `read` reads of this, and the bytes that it lay in: a view of the frame. */
  spanned<T>(read: () => T): { readonly value: T; readonly bytes: Uint8Array } {
    const start = this.#at;
    const value = read();
    return { value, bytes: this.#bytes.subarray(start, this.#at) };
  }

  /** The bytes that are left: a view of the frame. */
  rest(): Uint8Array {
    const start = this.#at;
    this.#at = this.#bytes.length;
    return this.#bytes.subarray(start);
  }

  byte(): number {
    const value = this.#view.getUint8(this.#at);
    this.#at += 1;
    return value;
  }

  /** An unsigned integer of 16 bits. */
  short(): number {
    const value = this.#view.getUint16(this.#at, LITTLE);
    this.#at += 2;
    return value;
  }

  /** A node, as an integer of 64 bits: its upper 16 are zeros. */
  node(): NodeId {
    const low = this.unsigned();
    return (this.unsigned() * HALF + low) as NodeId;
  }

  /** An unsigned integer of 32 bits. */
  unsigned(): number {
    const value = this.#view.getUint32(this.#at, LITTLE);
    this.#at += 4;
    return value;
  }

  /** A signed integer of `width` bytes, of up to four. */
  small(width: 1 | 2 | 4): number {
    const at = this.#at;
    this.#at += width;
    if (width === 1) return this.#view.getInt8(at);
    return width === 2 ? this.#view.getInt16(at, LITTLE) : this.#view.getInt32(at, LITTLE);
  }

  /** An unsigned integer of `bits` bits, a multiple of 64. */
  long(bits = 64): bigint {
    let value = 0n;
    for (let shift = 0; shift < bits; shift += 64) {
      value |= this.#view.getBigUint64(this.#at, LITTLE) << BigInt(shift);
      this.#at += 8;
    }
    return value;
  }

  /** A signed integer of `bits` bits, a multiple of 64. */
  signed(bits = 64): bigint {
    return BigInt.asIntN(bits, this.long(bits));
  }

  /** A float of `width` bytes. */
  float(width: 2 | 4 | 8): number {
    if (width === 2) return half(this.short());
    const at = this.#at;
    this.#at += width;
    return width === 4 ? this.#view.getFloat32(at, LITTLE) : this.#view.getFloat64(at, LITTLE);
  }

  /** Text, after its length. */
  text(): string {
    return UTF8.decode(this.bytes());
  }
}

/** The float whose 16 bits are `bits`: a sign, 5 of an exponent and 10 more. */
function half(bits: number): number {
  const sign = bits & 0x8000 ? -1 : 1;
  const exponent = (bits >> 10) & 0x1f;
  const fraction = (bits & 0x3ff) / 1024;
  if (exponent === 0x1f) return fraction === 0 ? sign * Infinity : NaN;
  return exponent === 0 ? sign * fraction * 2 ** -14 : sign * (1 + fraction) * 2 ** (exponent - 15);
}
