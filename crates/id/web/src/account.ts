/** What the app keeps of a person, and how the pages ask for it: `crates/id/src/api.rs`. */

import {
  Passkey,
  type PublicKey,
  SessionKey,
  Signer,
  decodeKey,
  encodeKey,
  forget,
  keep,
  principalBytes,
  recall,
} from "@oleaph/signer";

import { keyOfCode } from "./code.ts";

type Bytes = Uint8Array<ArrayBuffer>;

export type Kind = "passkey" | "browser" | "recovery";

/** A way into the account. */
export interface Way {
  readonly principal: string;
  readonly kind: Kind;
  readonly name: string;
  readonly since: number;
  readonly used: number | null;
}

/** A place at which the person is signed in. */
export interface SignIn {
  readonly id: string;
  readonly space: string;
  readonly domain: string;
  /** The way in that signed in. */
  readonly way: string;
  readonly name: string;
  readonly since: number;
  readonly until: number;
}

/** The account, as its owner sees it. */
export interface Account {
  readonly ways: readonly Way[];
  readonly signIns: readonly SignIn[];
}

/** Somebody, as one space knows them. */
export interface Person {
  readonly number: string;
  readonly domains: readonly string[];
  readonly since: number;
  readonly used: number;
}

/** What signing in came to. */
export interface SignedIn {
  readonly audience: string;
  readonly person: string;
  readonly until: number;
}

/** Why the app refused. */
export type Why = "malformed" | "unsigned" | "stranger" | "weak" | "missing" | "conflict" | "full";

/** The app refused something, and changed nothing. */
export class Refused extends Error {
  readonly why: Why;

  constructor(why: Why) {
    super(`refused: ${why}`);
    this.why = why;
  }
}

export function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function unhex(text: string): Bytes {
  return Uint8Array.from(text.match(/../g) ?? [], (pair) => Number.parseInt(pair, 16));
}

/** What `answer` says. */
async function said<T>(answer: Response): Promise<T> {
  if (answer.ok) {
    return (answer.status === 204 ? undefined : await answer.json()) as T;
  }
  const { refused } = (await answer.json().catch(() => ({}))) as { refused?: Why };
  throw refused === undefined || answer.status >= 500
    ? new Error(`the app answers ${answer.status}`)
    : new Refused(refused);
}

/** How long somebody who used a passkey may change the account: ten minutes. */
const PASSKEY_LASTS = 10 * 60 * 1000;

/** Under what name the browser's own key is kept in it. */
const BROWSER = "browser";

/** What an invitation is known by, as `crates/id/src/invitation.rs` names it. */
async function nameOf(secret: Bytes): Promise<string> {
  const text = new TextEncoder().encode("oleaph-id 2027-01 invitation");
  const length = (bytes: Uint8Array): Bytes => {
    const written = new Uint8Array(8);
    new DataView(written.buffer).setBigUint64(0, BigInt(bytes.length), true);
    return written;
  };
  const parts = new Blob([length(text), text, length(secret), secret]);
  return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", await parts.arrayBuffer())));
}

/** What the person knows this browser by. */
export function nameOfBrowser(agent: string): string {
  const first = (names: readonly (readonly [RegExp, string])[]): string | undefined =>
    names.find(([sign]) => sign.test(agent))?.[1];
  const browser = first([
    [/Edg\//, "Edge"],
    [/OPR\//, "Opera"],
    [/Firefox\/|FxiOS\//, "Firefox"],
    [/Chrome\/|CriOS\//, "Chrome"],
    [/Safari\//, "Safari"],
  ]);
  const system = first([
    [/iPhone/, "iPhone"],
    [/iPad/, "iPad"],
    [/Android/, "Android"],
    [/Windows/, "Windows"],
    [/Mac OS X/, "Mac"],
    [/CrOS/, "ChromeOS"],
    [/Linux/, "Linux"],
  ]);
  return [browser, system].filter((part) => part !== undefined).join(", ") || "?";
}

const here = (): string => nameOfBrowser(navigator.userAgent);

/** The public key of the passkey that browsers call `id`. */
async function keyOf(id: Bytes): Promise<PublicKey | undefined> {
  const answer = await fetch(`/api/passkeys/${hex(id)}`);
  if (answer.status === 404) {
    return undefined;
  }
  return decodeKey(unhex((await said<{ key: string }>(answer)).key));
}

/** What a new way in says of itself. */
interface Arriving {
  readonly name: string;
  readonly passkey?: { readonly id: string; readonly key: string };
}

/** A passkey that was made, which has yet to sign. */
export class NewPasskey {
  readonly #passkey: Passkey;

  private constructor(passkey: Passkey) {
    this.#passkey = passkey;
  }

  static async make(): Promise<NewPasskey> {
    const user = new Date().toLocaleDateString();
    const algorithms = ["ml-dsa-65", "ml-dsa-87", "ecdsa-p256"] as const;
    return new NewPasskey(await Passkey.create({ site: "Oleaph ID", user, algorithms }));
  }

  get #arriving(): Arriving {
    const { id, key } = this.#passkey;
    return { name: here(), passkey: { id: hex(id), key: hex(encodeKey(key)) } };
  }

  /** Opens an account with it. */
  async open(): Promise<Owner> {
    const owner = new Owner(await this.#passkey.signIn(PASSKEY_LASTS), "passkey");
    await owner.ask("POST", "account", this.#arriving);
    return owner;
  }

  /** Makes it a way into the account that invites it by `secret`. */
  async join(secret: string): Promise<Owner> {
    return Owner.join(await this.#passkey.signIn(PASSKEY_LASTS), "passkey", {
      secret,
      ...this.#arriving,
    });
  }
}

/** The owner of an account, who signs in one of their ways. */
export class Owner {
  readonly #signer: Signer;
  readonly kind: Kind;

  constructor(signer: Signer, kind: Kind) {
    this.#signer = signer;
    this.kind = kind;
  }

  /** The one whom this browser remembers, if it does and the account still does. */
  static async remembered(): Promise<Owner | undefined> {
    const signer = await recall(BROWSER);
    if (signer === undefined) {
      return undefined;
    }
    const owner = new Owner(signer, "browser");
    try {
      await owner.account();
      return owner;
    } catch (error) {
      if (error instanceof Refused && error.why === "stranger") {
        await forget(BROWSER);
        return undefined;
      }
      throw error;
    }
  }

  /** Whoever has a passkey that they pick. */
  static async byPasskey(): Promise<Owner> {
    return new Owner(await Passkey.choose(keyOf, PASSKEY_LASTS), "passkey");
  }

  /** Whoever has the recovery code whose symbols are `symbols`. */
  static async byCode(symbols: string): Promise<Owner> {
    const owner = new Owner(Signer.of(await keyOfCode(symbols)), "recovery");
    await owner.account();
    return owner;
  }

  /** The one whose account `signer` becomes a way into by the secret they show. */
  static async join(
    signer: Signer,
    kind: Kind,
    joining: Arriving & { readonly secret: string },
  ): Promise<Owner> {
    const owner = new Owner(signer, kind);
    await owner.ask("POST", "ways", joining);
    return owner;
  }

  /** Has this browser remember the account that invites it by `secret`. */
  static async joinHere(secret: string): Promise<Owner> {
    const signer = Signer.of(await SessionKey.generate());
    const owner = await Owner.join(signer, "browser", { secret, name: here() });
    await keep(BROWSER, signer);
    return owner;
  }

  async ask<T = void>(method: string, path: string, body?: unknown): Promise<T> {
    const init = body === undefined ? { method } : { method, body: JSON.stringify(body) };
    return said<T>(await this.#signer.fetch(`/api/${path}`, init));
  }

  /** The principal of the way they sign in, as the account lists it. */
  get principal(): string {
    return hex(principalBytes(this.#signer.principal));
  }

  async account(): Promise<Account> {
    return this.ask("GET", "account");
  }

  /** As whom the apps of `space` know them. */
  async persons(space: string): Promise<readonly Person[]> {
    return this.ask("GET", `spaces/${space}`);
  }

  /** Signs in to the app at `place` with its page's `key`: as `number`, or as somebody new. */
  async signIn(
    place: { readonly space: string; readonly domain: string },
    key: string,
    number?: string,
  ): Promise<SignedIn> {
    const drawn = hex(crypto.getRandomValues(new Uint8Array(32)));
    const who = number === undefined ? { new: drawn } : { person: number };
    return this.ask("POST", "sign-ins", { ...place, key, who });
  }

  /** Invites another way in, which is to be `kind`: the secret that it shows. */
  async invite(kind: Kind): Promise<string> {
    const secret = crypto.getRandomValues(new Uint8Array(32));
    await this.ask("POST", "invitations", { kind, name: await nameOf(secret) });
    return hex(secret);
  }

  /** Has this browser remember the account, unless it does. */
  async remember(): Promise<void> {
    if (this.kind === "passkey" && (await recall(BROWSER)) === undefined) {
      await Owner.joinHere(await this.invite("browser"));
    }
  }

  /** Makes the code whose symbols are `symbols` a way in, in place of the one before. */
  async takeCode(symbols: string): Promise<void> {
    const signer = Signer.of(await keyOfCode(symbols));
    const before = (await this.account()).ways.filter(({ kind }) => kind === "recovery");
    const secret = await this.invite("recovery");
    await Owner.join(signer, "recovery", { secret, name: new Date().toLocaleDateString() });
    for (const { principal } of before) {
      await this.remove(principal);
    }
  }

  async remove(principal: string): Promise<void> {
    await this.ask("DELETE", `ways/${principal}`);
    if (principal === this.principal && this.kind === "browser") {
      await forget(BROWSER);
    }
  }

  async signOut(signIn?: SignIn): Promise<void> {
    await this.ask("DELETE", signIn === undefined ? "sign-ins" : `sign-ins/${signIn.id}`);
  }

  /** Leaves the ways `kept` alone, and signs out everywhere. */
  async recover(kept: readonly string[]): Promise<void> {
    await this.ask("POST", "recovery", { keep: kept });
  }

  async close(): Promise<void> {
    await this.ask("DELETE", "account");
    await forget(BROWSER);
  }
}
