/** How long what a key holds lives, as the host is told. */

/** `length` in whole milliseconds, no shorter than it is. */
export function milliseconds(length: number): bigint {
  if (!(length >= 0 && length <= Number.MAX_SAFE_INTEGER)) {
    throw new RangeError(`expiresIn is ${length}, not a number of milliseconds`);
  }
  return BigInt(Math.ceil(length));
}
