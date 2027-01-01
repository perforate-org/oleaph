/**
 * ML-DSA-65 in JavaScript, by keys that are derived from a seed, 32 random bytes:
 * for where Web Cryptography has none. It is large, so what may do without
 * loads it only then.
 */

import { ml_dsa65 } from "@noble/post-quantum/ml-dsa.js";

import type { Bytes } from "./bytes.ts";

/** The public half of the key that FIPS 204 derives from `seed`. */
export function publicOf(seed: Bytes): Bytes {
  return new Uint8Array(ml_dsa65.keygen(seed).publicKey);
}

/** The signature over `message` by that key, with an empty context. */
export function signedBy(seed: Bytes, message: Bytes): Bytes {
  const { secretKey } = ml_dsa65.keygen(seed);
  return new Uint8Array(ml_dsa65.sign(message, secretKey, { extraEntropy: false }));
}
