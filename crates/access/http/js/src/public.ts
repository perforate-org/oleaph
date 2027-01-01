/** Public keys and signatures as Oleaph encodes them, and the principal a key authenticates. */

import { sha224 } from "@noble/hashes/sha2.js";

import { type Bytes, concat, hex, prefixed, unhex, utf8 } from "./bytes.ts";

/** What each algorithm is called by, and how its keys lie. */
const ALGORITHMS = {
  "ecdsa-p256": {
    id: 2,
    length: 65,
    spki: "3059301306072a8648ce3d020106082a8648ce3d030107034200",
  },
  "ml-dsa-65": { id: 4, length: 1952, spki: "308207b2300b0609608648016503040312038207a100" },
  "ml-dsa-87": { id: 7, length: 2592, spki: "30820a32300b060960864801650304031303820a2100" },
} as const;

/** An algorithm a browser or its passkeys sign with. */
export type Algorithm = keyof typeof ALGORITHMS;

/** A public key. */
export interface PublicKey {
  readonly algorithm: Algorithm;
  /** An ML-DSA key as FIPS 204 encodes it, or a P-256 one's uncompressed point. */
  readonly bytes: Bytes;
}

/** `bytes`, a key or a signature of `algorithm`, as Oleaph encodes either. */
export function tagged(algorithm: Algorithm, bytes: Uint8Array): Bytes {
  return concat(Uint8Array.of(ALGORITHMS[algorithm].id), prefixed(bytes));
}

/** `key` as an app takes it and keeps it. */
export function encodeKey({ algorithm, bytes }: PublicKey): Bytes {
  return tagged(algorithm, bytes);
}

/** The key that [`encodeKey`] encoded as `encoded`. */
export function decodeKey(encoded: Bytes): PublicKey {
  const named = (Object.keys(ALGORITHMS) as Algorithm[]).find((each) => {
    const { id, length } = ALGORITHMS[each];
    return encoded[0] === id && encoded.length === length + 5;
  });
  if (named === undefined) {
    throw new TypeError("a public key of no algorithm known here");
  }
  return { algorithm: named, bytes: encoded.slice(5) };
}

/** `key` as a DER `SubjectPublicKeyInfo`. */
export function spki({ algorithm, bytes }: PublicKey): Bytes {
  return concat(unhex(ALGORITHMS[algorithm].spki), bytes);
}

/** The key of `algorithm` that `der`, a `SubjectPublicKeyInfo`, holds. */
export function ofSpki(algorithm: Algorithm, der: Bytes): PublicKey {
  const { length, spki } = ALGORITHMS[algorithm];
  if (der.length !== spki.length / 2 + length) {
    throw new TypeError(`not a ${algorithm} public key`);
  }
  return { algorithm, bytes: der.slice(-length) };
}

/** The key that `der`, a `SubjectPublicKeyInfo` of any algorithm here, holds. */
export function keyOf(der: Bytes): PublicKey {
  const text = hex(der);
  const algorithm = (Object.keys(ALGORITHMS) as Algorithm[]).find((each) =>
    text.startsWith(ALGORITHMS[each].spki),
  );
  if (algorithm === undefined) {
    throw new TypeError("a public key of no algorithm known here");
  }
  return ofSpki(algorithm, der);
}

/** The CRC-32 of `bytes`, big-endian. */
function crc32(bytes: Uint8Array): Bytes {
  let crc = 0xffff_ffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = (crc >>> 1) ^ (crc & 1 ? 0xedb8_8320 : 0);
    }
  }
  const checksum = new Uint8Array(4);
  new DataView(checksum.buffer).setUint32(0, ~crc);
  return checksum;
}

const BASE32 = "abcdefghijklmnopqrstuvwxyz234567";

function base32(bytes: Uint8Array): string {
  const bits = Array.from(bytes, (byte) => byte.toString(2).padStart(8, "0")).join("");
  const symbols = bits.match(/.{1,5}/g) ?? [];
  return symbols.map((five) => BASE32.charAt(Number.parseInt(five.padEnd(5, "0"), 2))).join("");
}

/** What the last byte of a principal says it is: of a key, or of a program's user. */
const SELF_AUTHENTICATING = 2;
const DERIVED = 3;

/** What sets the users of programs apart from other principals that are derived. */
const PROGRAMS = utf8("\x0eoleaph program");

/** The bytes of the principal that the key whose DER is `der` authenticates. */
export function principalBytes(der: Bytes): Bytes {
  return concat(sha224(der), Uint8Array.of(SELF_AUTHENTICATING));
}

/** The text of the principal `key` authenticates: whom an app is told called. */
export function principalOf(key: PublicKey): string {
  return principalOfDer(spki(key));
}

/** The text of the principal that the key whose DER is `der` authenticates. */
export function principalOfDer(der: Bytes): string {
  return principalText(principalBytes(der));
}

/** The text of the principal of the user whom a program knows as `id`, as `Principal::of_user`. */
export function principalOfUser(id: string): string {
  return principalText(concat(sha224(concat(PROGRAMS, utf8(id))), Uint8Array.of(DERIVED)));
}

/** What a principal made of an app's name and the number it gave someone starts with. */
const ISSUERS = utf8("\u000doleaph issuer");

/** The text of the principal of whom the app `issuer` names gave the number `person`. */
export function principalOfPerson(issuer: Bytes, person: Bytes): string {
  return principalText(concat(sha224(concat(ISSUERS, issuer, person)), Uint8Array.of(DERIVED)));
}

/** Whether `text` is that of a principal: it holds a checksum, and dashes where they belong. */
export function isPrincipal(text: string): boolean {
  const symbols = text.replaceAll("-", "");
  if (symbols.length < 7 || [...symbols].some((symbol) => !BASE32.includes(symbol))) return false;
  return principalText(principalIn(text)) === text;
}

/** The text of the principal whose bytes are `principal`. */
function principalText(principal: Bytes): string {
  const text = base32(concat(crc32(principal), principal));
  return (text.match(/.{1,5}/g) ?? []).join("-");
}

/** The bytes of the principal whose text is `text`. */
export function principalIn(text: string): Bytes {
  const symbols = Array.from(text.replaceAll("-", ""), (symbol) => BASE32.indexOf(symbol));
  const bits = symbols.map((five) => five.toString(2).padStart(5, "0")).join("");
  const bytes = bits.match(/.{8}/g) ?? [];
  // A checksum comes first.
  return Uint8Array.from(bytes, (byte) => Number.parseInt(byte, 2)).slice(4);
}
