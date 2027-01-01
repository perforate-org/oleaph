/** The word of an app that signs people in, on whom a page's key speaks for. */

import { sha256 } from "@noble/hashes/sha2.js";

import { type Bytes, concat, prefixed, u32, u64, unhex, utf8 } from "./bytes.ts";
import type { SessionKey } from "./key.ts";
import { principalOfPerson, tagged } from "./public.ts";
import { Signer } from "./signer.ts";

/** The tag of a chain that starts at an app's word. */
const ROOT_WORD = 3;

/** What the digest of a word covers before the word. */
const DOMAIN = utf8("oleaph 2027-01 word of an app");

/** What the key signs, before that digest, to speak no more. */
const FAREWELL = utf8("oleaph 2027-01 farewell");

/** Where a space is, or an app of it, as `/.well-known/oleaph-place` tells. */
const PLACE = /^(\d+)(?:\+((?:[0-9a-f]{2})+))?(?:\/(.+))?$/;

/** An app's word that a page's key speaks for a person. */
export interface Word {
  /**
   * The app whose word it is, as `GET /.well-known/oleaph-place` at its origin
   * answers: `7/id`.
   */
  readonly issuer: string;
  /** The space it is for, named so too, without its app: `9`. */
  readonly audience: string;
  /** The 32 bytes that the app knows the person by towards that space. */
  readonly person: Bytes;
  /** When it ends, in milliseconds since the Unix epoch. */
  readonly until: number;
}

/** The bytes that a word names the place `text` by. */
function placeOf(text: string): Bytes {
  const [whole, space, area, app] = PLACE.exec(text) ?? [];
  if (whole === undefined) {
    throw new TypeError(`no place of a space or an app: ${text}`);
  }
  return concat(
    u32(Number(space)),
    area === undefined ? Uint8Array.of(0) : concat(Uint8Array.of(1), prefixed(unhex(area))),
    app === undefined ? new Uint8Array() : prefixed(utf8(app)),
  );
}

/** The public key of `session`, as an app that gives a word on it takes it. */
export function encodedKey(session: SessionKey): Bytes {
  return tagged(session.public.algorithm, session.public.bytes);
}

/** Who signs with `session`, once the app gave `word` on it. */
export function signedIn(session: SessionKey, { issuer, audience, person, until }: Word): Signer {
  const app = placeOf(issuer);
  const chain = concat(
    Uint8Array.of(ROOT_WORD),
    prefixed(app),
    prefixed(placeOf(audience)),
    person,
    encodedKey(session),
    u64(BigInt(until) * 1_000_000n),
    // No key lets another speak.
    u32(0),
  );
  return new Signer({ principal: principalOfPerson(app, person), chain, session, expires: until });
}

/**
 * Has the space that serves `url`, the page's own unless given, take requests of
 * `signer`, whom an app signed in, no more: whoever holds its key signs for no
 * one from then on. Whether it did; forget what was kept of it in either case.
 */
export async function signOut(signer: Signer, url: string | URL = "/_signout"): Promise<boolean> {
  const { chain, session } = signer.speaking;
  if (chain[0] !== ROOT_WORD) {
    throw new TypeError("no app signed them in: forget the key");
  }
  const word = chain.slice(1, -4);
  const farewell = concat(FAREWELL, sha256(concat(DOMAIN, word)));
  const signature = tagged(session.public.algorithm, await session.sign(farewell));
  const answer = await fetch(url, { method: "POST", body: concat(word, signature) });
  return answer.ok;
}
