/** Bytes, as Oleaph's encodings write them. */

/** Bytes a browser's functions take: not over shared memory. */
export type Bytes = Uint8Array<ArrayBuffer>;

const encoder = new TextEncoder();

/** `text` in UTF-8. */
export function utf8(text: string): Bytes {
  return encoder.encode(text);
}

/** `parts`, one after another. */
export function concat(...parts: readonly Uint8Array[]): Bytes {
  const whole = new Uint8Array(parts.reduce((length, part) => length + part.length, 0));
  let at = 0;
  for (const part of parts) {
    whole.set(part, at);
    at += part.length;
  }
  return whole;
}

/** `number` as a `u32`, little-endian. */
export function u32(number: number): Bytes {
  const bytes = new Uint8Array(4);
  new DataView(bytes.buffer).setUint32(0, number, true);
  return bytes;
}

/** `number` as a `u64`, little-endian. */
export function u64(number: bigint): Bytes {
  const bytes = new Uint8Array(8);
  new DataView(bytes.buffer).setBigUint64(0, number, true);
  return bytes;
}

/** `bytes` after their length. */
export function prefixed(bytes: Uint8Array): Bytes {
  return concat(u32(bytes.length), bytes);
}

/** `bytes` in lowercase hex. */
export function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** The bytes `text`, in hex, spells. */
export function unhex(text: string): Bytes {
  return Uint8Array.from(text.match(/../g) ?? [], (pair) => Number.parseInt(pair, 16));
}

/** `bytes` in base64. */
export function base64(bytes: Uint8Array): string {
  return btoa(Array.from(bytes, (byte) => String.fromCharCode(byte)).join(""));
}

/** The bytes `text`, in base64, spells. */
export function unbase64(text: string): Bytes {
  return Uint8Array.from(atob(text), (character) => character.charCodeAt(0));
}

/** `bytes` in base64url, without padding. */
export function base64url(bytes: Uint8Array): string {
  return base64(bytes).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
}

/** The bytes `text`, in base64url without padding, spells. */
export function unbase64url(text: string): Bytes {
  return unbase64(text.replaceAll("-", "+").replaceAll("_", "/"));
}
