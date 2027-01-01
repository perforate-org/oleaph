/** The key a page signs with: ML-DSA-65, which stands against a quantum computer. */

import { ml_dsa65 } from "@noble/post-quantum/ml-dsa.js";

import type { Bytes } from "./bytes.ts";
import type { PublicKey } from "./public.ts";

const ALGORITHM = "ml-dsa-65";
/** What Web Cryptography calls it. */
const NATIVE = "ML-DSA-65";

/**
 * A key as IndexedDB keeps it.
 *
 * The browser's own never leaves it: a script can ask for signatures, but
 * cannot read it. Where the browser signs no ML-DSA, the page does, and
 * keeps the seed, which any script of its origin can read.
 */
export type Secret =
  | { readonly held: "browser"; readonly key: CryptoKey }
  | { readonly held: "page"; readonly seed: Bytes };

/** What newer platforms add to `crypto.subtle`. */
type Published = {
  getPublicKey(key: CryptoKey, uses: readonly KeyUsage[]): Promise<CryptoKey>;
};

/** A key a page signs with. */
export class SessionKey {
  readonly public: PublicKey;
  readonly secret: Secret;

  constructor(publicKey: Bytes, secret: Secret) {
    this.public = { algorithm: ALGORITHM, bytes: publicKey };
    this.secret = secret;
  }

  /** A new key: the browser's, if it makes such keys. */
  static async generate(): Promise<SessionKey> {
    let pair: CryptoKeyPair;
    try {
      const made = await crypto.subtle.generateKey({ name: NATIVE }, false, ["sign", "verify"]);
      pair = made as CryptoKeyPair;
    } catch (error) {
      if (error instanceof DOMException && error.name === "NotSupportedError") {
        return SessionKey.ofSeed(crypto.getRandomValues(new Uint8Array(32)));
      }
      throw error;
    }
    // TypeScript's types do not name the format yet.
    const raw = "raw-public" as "raw";
    const publicKey = await crypto.subtle.exportKey(raw, pair.publicKey);
    return new SessionKey(new Uint8Array(publicKey), { held: "browser", key: pair.privateKey });
  }

  /** The key FIPS 204 derives from `seed`, 32 random bytes, signed with by the page. */
  static ofSeed(seed: Bytes): SessionKey {
    const { publicKey } = ml_dsa65.keygen(seed);
    return new SessionKey(new Uint8Array(publicKey), { held: "page", seed });
  }

  /**
   * The same key as {@link SessionKey.ofSeed}, held and signed with by the
   * platform if it can.
   */
  static async holding(seed: Bytes): Promise<SessionKey> {
    // TypeScript's types name neither these formats nor `getPublicKey` yet.
    const { subtle } = crypto as unknown as { subtle: SubtleCrypto & Partial<Published> };
    try {
      const raw = "raw-seed" as "raw";
      const key = await subtle.importKey(raw, seed, { name: NATIVE }, false, ["sign"]);
      const shown = await subtle.getPublicKey?.(key, ["verify"]);
      if (shown !== undefined) {
        const publicKey = await subtle.exportKey("raw-public" as "raw", shown);
        return new SessionKey(new Uint8Array(publicKey), { held: "browser", key });
      }
    } catch {
      // It knows no such keys: each platform says so in its own way.
    }
    return SessionKey.ofSeed(seed);
  }

  /** The signature over `message`, with an empty context. */
  async sign(message: Bytes): Promise<Bytes> {
    if (this.secret.held === "browser") {
      const signature = await crypto.subtle.sign({ name: NATIVE }, this.secret.key, message);
      return new Uint8Array(signature);
    }
    const { secretKey } = ml_dsa65.keygen(this.secret.seed);
    return new Uint8Array(ml_dsa65.sign(message, secretKey, { extraEntropy: false }));
  }
}
