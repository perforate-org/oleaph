/**
 * Integers of a fixed width as bytes that sort as they do.
 *
 * The engine that runs apps interprets JS, and takes some 100 ns for each
 * step but 20 µs to set up a `for` over the items of anything. So what
 * runs for each key of a range works on 64 bits at once, and loops over none.
 */

/** Integers of a width in bytes, of up to 16, which have a sign or not. */
export class Shape {
  readonly width: number;
  readonly #bits: number;
  readonly #signed: boolean;
  /** What is added to have the first integer lie as zeros. */
  readonly #offset: bigint;

  constructor(width: number, signed: boolean) {
    this.width = width;
    this.#bits = width * 8;
    this.#signed = signed;
    this.#offset = signed ? 1n << BigInt(width * 8 - 1) : 0n;
  }

  /**
   * The bytes of `value`, the most significant first, the sign flipped when
   * they have one: a view that the next call writes over.
   */
  sorted(value: bigint): Uint8Array {
    const fits = this.#signed ? BigInt.asIntN(this.#bits, value) : BigInt.asUintN(this.#bits, value);
    if (fits !== value) {
      throw new RangeError(`${value} does not fit in ${this.#bits} bits`);
    }
    const shifted = value + this.#offset;
    if (this.width > HALF) {
      HALVES.setBigUint64(0, shifted >> 64n);
    }
    // Takes the lower 64 bits.
    HALVES.setBigUint64(HALF, shifted);
    return LAID.subarray(LAID.length - this.width);
  }

  /** The integer that {@link sorted} laid out as `bytes`. */
  unsorted(bytes: Uint8Array): bigint {
    HALVES.setBigUint64(HALF, 0n);
    LAID.set(bytes, LAID.length - this.width);
    const lower = HALVES.getBigUint64(HALF);
    const shifted = this.width > HALF ? (HALVES.getBigUint64(0) << 64n) | lower : lower;
    return shifted - this.#offset;
  }
}

/** How many bytes 64 bits are. */
const HALF = 8;

/** Where an integer is laid out: the widest are two halves. */
const LAID = new Uint8Array(2 * HALF);
const HALVES = new DataView(LAID.buffer);

/** `value` as a big integer, if it is an integer. */
export function whole(value: number | bigint): bigint {
  if (typeof value !== "bigint" && !Number.isInteger(value)) {
    throw new RangeError(`${value} is no integer`);
  }
  return BigInt(value);
}
