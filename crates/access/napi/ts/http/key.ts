/** The key of a client, and what it shows in the key's place: the other side of `remote/src/pass.rs`. */

import { blake3 } from "@noble/hashes/blake3.js";
import {
  base64url,
  type Bytes,
  concat,
  hex,
  prefixed,
  principalBytes,
  SessionKey,
  spki,
  tagged,
  u64,
  unhex,
  utf8,
} from "@oleaph/signer/wire";
import { sha256 } from "@noble/hashes/sha2.js";

import { OleaphError } from "../error.ts";

/** What the text of a key starts with, as `oleaph key --secret` prints it. */
const MARK = "oleaph_sk_";
const TEXT = /^oleaph_sk_[0-9a-f]{64}$/i;

/** What `NodeSecret` derives the key from that `--client` names. */
const CONTEXT = utf8("oleaph 2026-11 replica transport key ml-dsa-65");

/** What the bytes that a grant signs begin with. */
const SIGNED = utf8("oleaph 2026-12 http client");

/**
 * How long a grant is good for, in milliseconds. A node takes an hour: the rest
 * is for a clock that is ahead of the node's.
 */
const GOOD = 50 * 60_000;

/** How long before its end a grant is not used any more. */
const SPARE = 5 * 60_000;

/** A new secret of a client, as text. */
export function drawn(): string {
  return MARK + hex(crypto.getRandomValues(new Uint8Array(32)));
}

/** What a client shows who it is by, at one host, for a while. */
export type Pass = {
  readonly token: Bytes;
  readonly grant: Bytes;
  /** When it is no more to be used, by the program's clock. */
  readonly until: number;
};

/** The key that a node lets a client in by. */
export class ClientKey {
  /** What the key is derived from. */
  readonly #seed: Bytes;
  #held: SessionKey | undefined;

  /** The one whose secret is `text`. */
  constructor(text: string) {
    const given = text.trim();
    if (!TEXT.test(given)) {
      const why = `the key of a client is \`${MARK}\` and 64 hex digits, as \`generateKey\` makes it`;
      throw new OleaphError("invalid-argument", why);
    }
    const secret = unhex(given.slice(MARK.length));
    this.#seed = new Uint8Array(blake3(secret, { context: CONTEXT }));
  }

  /** Its public half, as `--client` takes it. */
  get public(): string {
    const { algorithm, bytes } = SessionKey.ofSeed(this.#seed).public;
    return `${algorithm}:${hex(bytes)}`;
  }

  /** A new pass at `host`, whose token was never shown before. */
  async pass(host: string): Promise<Pass> {
    const key = (this.#held ??= await SessionKey.holding(this.#seed));
    const token = crypto.getRandomValues(new Uint8Array(32));
    const now = Date.now();
    const until = u64(BigInt(now + GOOD));
    const signed = concat(SIGNED, prefixed(utf8(host.toLowerCase())), sha256(token), until);
    const signature = tagged(key.public.algorithm, await key.sign(signed));
    const of = prefixed(principalBytes(spki(key.public)));
    return { token, grant: concat(of, until, signature), until: now + GOOD - SPARE };
  }
}

/** The headers that show `pass`, with its grant if a node is to learn of it. */
export function shown({ token, grant }: Pass, whole: boolean): Record<string, string> {
  const headers = { authorization: `Bearer ${base64url(token)}` };
  return whole ? { ...headers, "oleaph-grant": base64url(grant) } : headers;
}
