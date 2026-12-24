/**
 * The bytes that cross to the native side and back: the other side of
 * `driver/src/frame.rs`. One buffer goes over for a call and one comes back,
 * whatever it reads or writes.
 */

import type { NodeId } from "@oleaph/data";

/** What says whether a value follows, or a failure. */
const NONE = 0;
const FAILED = 2;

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

  /** Bytes as they are: whoever reads them knows how many. */
  raw(value: Uint8Array): this {
    const at = this.#place(value.length);
    this.#bytes.set(value, at);
    return this;
  }

  /** An unsigned integer of 16 bits. */
  short(value: number): this {
    const at = this.#place(2);
    this.#view.setUint16(at, value, LITTLE);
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

  /** Bytes after their length: a view of the frame. */
  bytes(): Uint8Array {
    const start = this.#at + 4;
    const end = start + this.#view.getUint32(this.#at, LITTLE);
    this.#at = end;
    return this.#bytes.subarray(start, end);
  }

  byte(): number {
    const value = this.#view.getUint8(this.#at);
    this.#at += 1;
    return value;
  }

  /** The next `length` bytes: a view of the frame. */
  raw(length: number): Uint8Array {
    const start = this.#at;
    this.#at += length;
    return this.#bytes.subarray(start, this.#at);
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

  /** Whether a failure is next: it is read past if so. */
  failed(): boolean {
    const failed = this.#bytes[this.#at] === FAILED;
    this.#at += failed ? 1 : 0;
    return failed;
  }

  /** Bytes, or nothing. */
  held(): Uint8Array | undefined {
    return this.byte() === NONE ? undefined : this.bytes();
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
