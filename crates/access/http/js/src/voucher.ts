/** Vouchers of Oleaph Storage, by which a page reads and puts an app's objects itself. */

import { sha256 } from "@noble/hashes/sha2.js";

import { type Bytes, base64url, concat, unbase64url, utf8 } from "./bytes.ts";

/** What a secret is hashed after, so that its hash names nothing else. */
const CONTEXT = utf8("oleaph 2026-12 objects voucher\0");

const SECRET_LENGTH = 32;

/** A voucher as its holder has it. */
export interface HeldVoucher {
  /** What the app records it by (`db.bucket(…).vouch`). */
  readonly id: Bytes;
  /**
   * What redeems it, as the `voucher` field of the query of
   * `/_objects/<bucket>/<key>`: no one else is to know it, the app included.
   */
  readonly secret: string;
}

/** The id of the voucher that `secret` redeems. */
export function voucherId(secret: string): Bytes {
  return sha256(concat(CONTEXT, unbase64url(secret))) as Bytes;
}

/** A voucher of a new secret, good for nothing until an app records its id. */
export function newVoucher(): HeldVoucher {
  const secret = base64url(crypto.getRandomValues(new Uint8Array(SECRET_LENGTH)));
  return { id: voucherId(secret), secret };
}
