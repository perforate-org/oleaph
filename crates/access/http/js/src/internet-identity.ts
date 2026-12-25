/**
 * Internet Identity: the user signs in at its page, in a window of its own,
 * and the Internet Computer lets a session key sign for the principal it
 * knows the user by at this page's origin.
 *
 * The window is spoken to as wallets of the Internet Computer are: JSON-RPC
 * over `postMessage` (ICRC-29), asking for a delegation (ICRC-34).
 */

import { type Bytes, base64, concat, prefixed, u32, u64, unbase64 } from "./bytes.ts";
import { SessionKey } from "./key.ts";
import { type PublicKey, keyOf, principalOfDer, spki, tagged } from "./public.ts";
import { Signer } from "./signer.ts";

/** The tag of a chain that starts at a canister's key. */
const ROOT_CANISTER = 1;

/** How often the window is asked whether it is ready, and told we still are. */
const HEARTBEAT = 300;

/** What Internet Identity answers a user who refuses with, as ICRC-25 numbers it. */
const REFUSED = 3001;

/** One key letting the next speak, as ICRC-34 writes it. */
export interface Hop {
  readonly delegation: {
    /** The DER of the key it lets speak, in base64. */
    readonly pubkey: string;
    /** When it ends, in nanoseconds since the Unix epoch, in decimal. */
    readonly expiration: string;
    readonly targets?: readonly string[];
    readonly permissions?: string;
  };
  readonly signature: string;
}

/** What Internet Identity answers. */
export interface Delegated {
  /** The DER of the key that names the user, in base64. */
  readonly publicKey: string;
  readonly signerDelegation: readonly Hop[];
}

/** An answer to a JSON-RPC request. */
interface Answer {
  readonly id: unknown;
  readonly result?: unknown;
  readonly error?: { readonly code: number; readonly message: string };
}

function broken(why: string): DOMException {
  return new DOMException(`Internet Identity's answer ${why}`, "DataError");
}

/** The key a hop lets speak, and when it ends, once it is one a node takes. */
function hopOf({ delegation, signature }: Hop): readonly [PublicKey, bigint, Bytes] {
  const { pubkey, expiration, targets, permissions } = delegation;
  if (targets !== undefined || permissions !== undefined) {
    throw broken("is only for some canisters or calls of the Internet Computer");
  }
  return [keyOf(unbase64(pubkey)), BigInt(expiration), unbase64(signature)];
}

/** Whoever signs with `session`, which `delegated` lets speak for the user. */
export function signerOf(session: SessionKey, delegated: Delegated): Signer {
  const user = unbase64(delegated.publicKey);
  const [first, ...rest] = delegated.signerDelegation.map(hopOf);
  if (first === undefined) {
    throw broken("lets no key speak");
  }
  let [speaking, ends, signature] = first;
  const parts = [
    Uint8Array.of(ROOT_CANISTER),
    prefixed(user),
    tagged(speaking.algorithm, speaking.bytes),
    u64(ends),
    prefixed(signature),
    u32(rest.length),
  ];
  for (const [next, until, signed] of rest) {
    parts.push(
      tagged(next.algorithm, next.bytes),
      u64(until),
      // Signed by the key before it.
      tagged(speaking.algorithm, signed),
    );
    speaking = next;
    ends = until < ends ? until : ends;
  }
  if (principalOfDer(spki(speaking)) !== principalOfDer(spki(session.public))) {
    throw broken("lets another key speak");
  }
  const expires = Number(ends / 1_000_000n);
  return new Signer({ principal: principalOfDer(user), chain: concat(...parts), session, expires });
}

/** Asks `popup`, a page of `origin`, for `method`, once it is ready. */
function ask(popup: Window, origin: string, method: string, params: unknown): Promise<unknown> {
  const asked = crypto.randomUUID();
  let sent = false;
  const say = (message: object): void => popup.postMessage({ jsonrpc: "2.0", ...message }, origin);
  return new Promise((resolve, reject) => {
    const listening = new AbortController();
    const heard = ({ source, origin: from, data }: MessageEvent<Answer | null>): void => {
      if (source !== popup || from !== origin || typeof data !== "object" || data === null) {
        return;
      }
      if (data.id !== asked) {
        if (data.result === "ready" && !sent) {
          sent = true;
          say({ id: asked, method, params });
        }
        return;
      }
      stop();
      if (data.error === undefined) {
        resolve(data.result);
      } else {
        const { code, message } = data.error;
        reject(new DOMException(message, code === REFUSED ? "AbortError" : "OperationError"));
      }
    };
    // It also takes us for gone once we stop asking.
    const beating = setInterval(() => {
      if (popup.closed) {
        stop();
        reject(new DOMException("the user closed the window", "AbortError"));
      } else {
        say({ id: crypto.randomUUID(), method: "icrc29_status" });
      }
    }, HEARTBEAT);
    function stop(): void {
      clearInterval(beating);
      listening.abort();
    }
    addEventListener("message", heard, { signal: listening.signal });
  });
}

/** Where Internet Identity is, and whom it takes this page for. */
export interface Identifying {
  /** The page users sign in at: `https://id.ai/authorize` unless given. */
  readonly url?: string | URL;
  /**
   * The origin whose principals users get, in place of this page's: of a
   * canister that lists this page's origin at
   * `/.well-known/ii-alternative-origins`.
   */
  readonly derivationOrigin?: string;
}

/** An Internet Identity to sign in with. */
export class InternetIdentity {
  readonly #url: URL;
  readonly #derivationOrigin: string | undefined;

  constructor({ url = "https://id.ai/authorize", derivationOrigin }: Identifying = {}) {
    this.#url = new URL(url);
    this.#derivationOrigin = derivationOrigin;
  }

  /**
   * Asks the user to sign in: whoever signs as their principal for
   * `milliseconds`, a day unless given, and at most thirty.
   *
   * It opens a window, which a browser lets a page do only as the user
   * clicks: call it from the click, with nothing awaited before.
   */
  async signIn(milliseconds = 24 * 60 * 60 * 1000): Promise<Signer> {
    const popup = open(this.#url, "oleaph-internet-identity");
    if (popup === null) {
      throw new DOMException("the browser opened no window: sign in from a click", "NotAllowedError");
    }
    try {
      const session = await SessionKey.generate();
      const delegated = await ask(popup, this.#url.origin, "icrc34_delegation", {
        publicKey: base64(spki(session.public)),
        maxTimeToLive: String(BigInt(milliseconds) * 1_000_000n),
        ...(this.#derivationOrigin === undefined
          ? {}
          : { icrc95DerivationOrigin: this.#derivationOrigin }),
      });
      return signerOf(session, delegated as Delegated);
    } finally {
      popup.close();
    }
  }
}
