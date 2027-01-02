// node:crypto for an Oleaph app: unenv's, with the hashes and HMACs
// middleware asks for (ETags, signed cookies) from @noble/hashes. Random
// bytes and numbers come from Web Crypto, whose values the host gives.
import { md5, sha1 } from "@noble/hashes/legacy.js";
import { sha256, sha384, sha512 } from "@noble/hashes/sha2.js";
import { hmac } from "@noble/hashes/hmac.js";
import { Buffer } from "node:buffer";
import * as unenv from "unenv/node/crypto";

export * from "unenv/node/crypto";

const HASHES = { md5, sha1, sha256, sha384, sha512 };

function hashed(name) {
  const hash = HASHES[String(name).toLowerCase().replace("-", "")];
  if (hash === undefined) {
    throw new Error(`crypto: the hash ${name} is not available in Oleaph apps`);
  }
  return hash;
}

const bytes = (data, encoding) =>
  typeof data === "string" ? Buffer.from(data, encoding ?? "utf8") : data;

/** A hash or an HMAC being fed, as Node's Hash and Hmac. */
class Digesting {
  #state;
  constructor(state) {
    this.#state = state;
  }
  update(data, encoding) {
    this.#state.update(bytes(data, encoding));
    return this;
  }
  digest(encoding) {
    const out = Buffer.from(this.#state.digest());
    return encoding === undefined ? out : out.toString(encoding);
  }
}

export function createHash(name) {
  return new Digesting(hashed(name).create());
}

export function createHmac(name, key) {
  return new Digesting(hmac.create(hashed(name), bytes(key)));
}

export function timingSafeEqual(a, b) {
  if (a.length !== b.length) {
    throw new RangeError("Input buffers must have the same byte length");
  }
  let differs = 0;
  for (let at = 0; at < a.length; at += 1) {
    differs |= a[at] ^ b[at];
  }
  return differs === 0;
}

export function randomBytes(size, done) {
  const out = Buffer.alloc(size);
  globalThis.crypto.getRandomValues(out);
  if (done === undefined) {
    return out;
  }
  queueMicrotask(() => done(null, out));
  return undefined;
}

export const randomUUID = () => globalThis.crypto.randomUUID();

/** How many values six random bytes have, the most that Node takes a range of. */
const SIX_BYTES = 2 ** 48;

/** A random whole number from `min` up to, but not, `max`, each as likely. */
function between(min, max) {
  const range = max - min;
  // Those past the last whole range would make its first numbers likelier.
  const even = SIX_BYTES - (SIX_BYTES % range);
  for (;;) {
    const drawn = randomBytes(6).readUIntBE(0, 6);
    if (drawn < even) return min + (drawn % range);
  }
}

/** `randomInt([min, ]max[, callback])`, as Node's. */
export function randomInt(...given) {
  const done = typeof given.at(-1) === "function" ? given.pop() : undefined;
  const [min, max] = given.length < 2 || given[1] === undefined ? [0, given[0]] : given;
  for (const [name, value] of Object.entries({ min, max })) {
    if (!Number.isSafeInteger(value)) {
      const error = new TypeError(`The "${name}" argument must be a safe integer. Received ${String(value)}`);
      throw Object.assign(error, { code: "ERR_INVALID_ARG_TYPE" });
    }
  }
  if (max <= min || max - min >= SIX_BYTES) {
    const error = new RangeError(`"max" must be greater than "min" (${min}) by less than 2 ** 48. Received ${max}`);
    throw Object.assign(error, { code: "ERR_OUT_OF_RANGE" });
  }
  const drawn = between(min, max);
  if (done === undefined) return drawn;
  queueMicrotask(() => done(null, drawn));
  return undefined;
}

export default {
  ...unenv.default,
  createHash,
  createHmac,
  timingSafeEqual,
  randomBytes,
  randomInt,
  randomUUID,
};
