/** Integers of a fixed width as bytes that sort as they do. */

/** A width in bytes, and whether the integers of it have a sign. */
export type Shape = { readonly width: number; readonly signed: boolean };

/**
 * The bytes of `value`, the most significant first, the sign flipped when
 * they have one.
 */
export function sorted(value: bigint, { width, signed }: Shape): number[] {
  const bits = width * 8;
  const fits = signed ? BigInt.asIntN(bits, value) : BigInt.asUintN(bits, value);
  if (fits !== value) {
    throw new RangeError(`${value} does not fit in ${bits} bits`);
  }
  let shifted = value + offset({ width, signed });
  const bytes = new Array<number>(width);
  for (let at = width - 1; at >= 0; at -= 1) {
    bytes[at] = Number(shifted & 0xffn);
    shifted >>= 8n;
  }
  return bytes;
}

/** The integer that {@link sorted} laid out as `bytes`. */
export function unsorted(bytes: Iterable<number>, shape: Shape): bigint {
  let value = 0n;
  for (const byte of bytes) {
    value = (value << 8n) | BigInt(byte);
  }
  return value - offset(shape);
}

/** `value` as a big integer, if it is an integer. */
export function whole(value: number | bigint): bigint {
  if (typeof value !== "bigint" && !Number.isInteger(value)) {
    throw new RangeError(`${value} is no integer`);
  }
  return BigInt(value);
}

function offset({ width, signed }: Shape): bigint {
  return signed ? 1n << BigInt(width * 8 - 1) : 0n;
}
