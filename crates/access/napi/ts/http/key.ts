/** Who asks, and what they show in the place of their key: the other side of `remote/src/pass.rs`. */

import type { Signer } from "@oleaph/signer";
import { blake3 } from "@noble/hashes/blake3.js";
import {
  base64url,
  type Bytes,
  concat,
  hex,
  prefixed,
  principalBytes,
  principalIn,
  publicDerived,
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

/** What says whose a grant is, and what the bytes that it signs begin with. */
const CLIENT = [Uint8Array.of(0), utf8("oleaph 2026-12 http client")] as const;
const USER = [Uint8Array.of(1), utf8("oleaph 2026-12 http user")] as const;

/**
 * How long the grants of clients and of users are good for, and how long before
 * their end they are not used any more, in milliseconds. A node takes an hour,
 * and five minutes: the rest is for a clock that is ahead of the node's.
 */
const GOOD = 50 * 60_000;
const SPARE = 5 * 60_000;
const GOOD_USER = 4 * 60_000;
const SPARE_USER = 2 * 60_000;

/** A new secret of a client, as text. */
export function drawn(): string {
  return MARK + hex(crypto.getRandomValues(new Uint8Array(32)));
}

/** What the key is derived from of the client whose secret is `text`. */
function seedOf(text: string): Bytes {
  const given = text.trim();
  if (!TEXT.test(given)) {
    const why = `the key of a client is \`${MARK}\` and 64 hex digits, as \`generateKey\` makes it`;
    throw new OleaphError("invalid-argument", why);
  }
  const secret = unhex(given.slice(MARK.length));
  return new Uint8Array(blake3(secret, { context: CONTEXT }));
}

/**
 * The public half of the key of the client whose secret is `text`, as `--client`
 * takes it. Nothing else here makes keys in JavaScript, which is large.
 */
export function publicText(text: string): string {
  return `ml-dsa-65:${hex(publicDerived(seedOf(text)))}`;
}

/** What a client shows who it is by, at one host, for a while. */
export type Pass = {
  readonly token: Bytes;
  readonly grant: Bytes;
  /** When it is no more to be used, by the program's clock. */
  readonly until: number;
};

/** Somebody who shows a node who they are. */
export interface Shows {
  /** A new pass at `host`, whose token was never shown before. */
  pass(host: string): Promise<Pass>;
  /**
   * What a request that changes something goes by, so that it may be sent again
   * and changes that once, if they can have such.
   */
  once(): string | undefined;
}

/** Who grants something. */
interface Granting {
  readonly kind: typeof CLIENT | typeof USER;
  /** What says who they are. */
  readonly of: Bytes;
  /** What they sign of it, where their key alone does not tell. */
  readonly named?: Bytes;
  readonly session: SessionKey;
}

/** The grant of somebody for a new token at `host` until `until`. */
async function granted(
  { kind: [kind, domain], of, named = new Uint8Array(), session }: Granting,
  host: string,
  until: number,
): Promise<Omit<Pass, "until">> {
  const token = crypto.getRandomValues(new Uint8Array(32));
  const end = u64(BigInt(until));
  const signed = concat(domain, named, prefixed(utf8(host.toLowerCase())), sha256(token), end);
  const signature = tagged(session.public.algorithm, await session.sign(signed));
  return { token, grant: concat(kind, of, end, signature) };
}

/** A user, through the key that a page holds. */
export class User implements Shows {
  readonly #signer: Signer;

  constructor(signer: Signer) {
    this.#signer = signer;
  }

  async pass(host: string): Promise<Pass> {
    const { principal, chain, session, expires = Infinity } = this.#signer.speaking;
    const now = Date.now();
    if (expires <= now) {
      throw new OleaphError("unauthenticated", "the session ended: sign in again");
    }
    const until = Math.floor(Math.min(now + GOOD_USER, expires));
    const named = prefixed(principalIn(principal));
    const shown = await granted({ kind: USER, of: chain, named, session }, host, until);
    return { ...shown, until: Math.max(until - SPARE_USER, now + 1) };
  }

  once(): string {
    const drawn = crypto.getRandomValues(new Uint8Array(16));
    return base64url(concat(u64(BigInt(Date.now() + GOOD_USER)), drawn));
  }
}

/** The key that a node lets a client in by. */
export class ClientKey implements Shows {
  readonly #text: string;
  /** What the key is derived from. */
  readonly #seed: Bytes;
  #held: SessionKey | undefined;

  /** The one whose secret is `text`. */
  constructor(text: string) {
    this.#seed = seedOf(text);
    this.#text = text.trim();
  }

  /** Its secret, as text. */
  get secret(): string {
    return this.#text;
  }

  async pass(host: string): Promise<Pass> {
    const key = (this.#held ??= await SessionKey.holding(this.#seed));
    const of = prefixed(principalBytes(spki(key.public)));
    const until = Date.now() + GOOD;
    const shown = await granted({ kind: CLIENT, of, session: key }, host, until);
    return { ...shown, until: until - SPARE };
  }

  /** None: what a program changes, no node remembers. */
  once(): undefined {
    return undefined;
  }
}

/** The headers that show `pass`, with its grant if a node is to learn of it. */
export function shown({ token, grant }: Pass, whole: boolean): Record<string, string> {
  const headers = { authorization: `Bearer ${base64url(token)}` };
  return whole ? { ...headers, "oleaph-grant": base64url(grant) } : headers;
}
