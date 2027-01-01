/** The recovery code: a key written down in letters and digits that are hard to confuse. */

import { SessionKey } from "@oleaph/signer";

/** Crockford's base32: no I, L, O or U. */
const SYMBOLS = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/** How many symbols a code has: 160 bits. */
const LENGTH = 32;

/** A new code, in groups of four. */
export function newCode(): string {
  const drawn = crypto.getRandomValues(new Uint8Array(LENGTH));
  const symbols = Array.from(drawn, (byte) => SYMBOLS.charAt(byte % SYMBOLS.length)).join("");
  return (symbols.match(/.{4}/g) ?? []).join("-");
}

/** The symbols of the code that somebody typed as `text`, if it is as long as one. */
export function readCode(text: string): string | undefined {
  const plain = text
    .toUpperCase()
    .replace(/[\s-]/g, "")
    .replace(/[IL]/g, "1")
    .replaceAll("O", "0");
  const known = [...plain].every((symbol) => SYMBOLS.includes(symbol));
  return known && plain.length === LENGTH ? plain : undefined;
}

/** The key that the code whose symbols are `symbols` stands for. */
export async function keyOfCode(symbols: string): Promise<SessionKey> {
  const named = new TextEncoder().encode(`oleaph-id 2027-01 recovery code ${symbols}`);
  return SessionKey.ofSeed(new Uint8Array(await crypto.subtle.digest("SHA-256", named)));
}
