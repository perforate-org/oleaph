import type { Link } from "./link.ts";

/** What a key lets its holder do; `admin` is everything, on every index. */
export type Right = "search" | "documents" | "admin";

/** What a key is for. */
export interface KeyTerms {
  /** What to know it by. */
  name?: string;
  rights: readonly Right[];
  /** Names, or how they begin with a `*` after it; every index unless given. */
  indexes?: readonly string[];
  /** When it ends, in seconds since 1970. */
  expires?: number;
}

/** A key as it is told when it is made, and never again. */
export type MadeKey = KeyTerms & { id: string; key: string };

/** A server's keys, for who shows it one with the right `admin`. */
export class SearchKeys {
  readonly #link: Link;

  constructor(link: Link) {
    this.#link = link;
  }

  async make(terms: KeyTerms): Promise<MadeKey> {
    return this.#link.ask("POST", ["keys"], terms);
  }

  async list(): Promise<(KeyTerms & { id: string })[]> {
    const { keys } = await this.#link.ask<{ keys: MadeKey[] }>("GET", ["keys"]);
    return keys;
  }

  /** Ends the key called `id`, and all that were narrowed from it. */
  async delete(id: string): Promise<void> {
    await this.#link.ask("DELETE", ["keys", id]);
  }
}

/** What a narrowed key is limited to, beside what its key is. */
export interface KeyLimits {
  indexes?: readonly string[];
  /** What holds of every document it finds. Values go in with {@link filter}. */
  filter?: string;
  /** When it ends, in seconds since 1970. */
  expires?: number;
}

/** What a secret's hash is taken after. */
const CONTEXT = "oleaph 2026-12 search key\0";

/**
 * A key that searches no more than `limits` let it, made of `key` without
 * asking the server. It is for a server of yours to hand to a page: give the
 * page this one, never `key`.
 */
export async function narrowKey(key: string, limits: KeyLimits): Promise<string> {
  const end = key.lastIndexOf(".");
  if (end < 0) {
    throw new TypeError("this is no key of Oleaph Search");
  }
  const [rest, proof] = [key.slice(0, end), bytesOf(key.slice(end + 1))];
  const by = rest.includes(".") ? proof : await lockOf(proof);
  const text = new TextEncoder();
  const said = base64Of(text.encode(JSON.stringify(limits)));
  const algorithm = { name: "HMAC", hash: "SHA-256" };
  const signer = await crypto.subtle.importKey("raw", by, algorithm, false, ["sign"]);
  const tag = await crypto.subtle.sign("HMAC", signer, text.encode(said));
  return `${rest}.${said}.${base64Of(new Uint8Array(tag))}`;
}

async function lockOf(secret: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
  const context = new TextEncoder().encode(CONTEXT);
  const hash = await crypto.subtle.digest("SHA-256", new Uint8Array([...context, ...secret]));
  return new Uint8Array(hash);
}

function bytesOf(text: string): Uint8Array<ArrayBuffer> {
  const binary = atob(text.replaceAll("-", "+").replaceAll("_", "/"));
  return Uint8Array.from(binary, (byte) => byte.charCodeAt(0));
}

function base64Of(bytes: Uint8Array): string {
  const binary = Array.from(bytes, (byte) => String.fromCharCode(byte)).join("");
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
}
