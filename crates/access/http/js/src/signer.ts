/** Who signs a page's requests, and the requests they sign. */

import { type Bytes, base64url, concat, prefixed, u32, u64, utf8 } from "./bytes.ts";
import { SessionKey } from "./key.ts";
import { principalBytes, principalOf, tagged } from "./public.ts";
import { SignedSocket } from "./socket.ts";

/** What the session key signs first. */
const DOMAIN = utf8("oleaph 2026-12 http request");

/**
 * How long a request may be on its way: half of what a node takes, so that
 * a clock two minutes off, either way, still signs.
 */
const ON_ITS_WAY = 150_000;

/** The headers that say how a request is signed, which its signature does not cover. */
const OURS = ["oleaph-chain", "oleaph-signature", "oleaph-expiry", "oleaph-headers"];

/**
 * The cookie, and the header, that tell which version of an app a browser
 * gets, while some people get another one before everybody does.
 */
const PERSON = "oleaph-person";

/** The name that the page's cookie of [`PERSON`] holds, for a request to `url`. */
function personAt(url: URL): string | undefined {
  // Elsewhere the browser may have another name, which no script can read.
  if (globalThis.location?.origin !== url.origin) {
    return undefined;
  }
  const cookies = globalThis.document?.cookie.split("; ") ?? [];
  const named = cookies.find((cookie) => cookie.startsWith(`${PERSON}=`));
  return named?.slice(PERSON.length + 1);
}

/** The methods whose requests change nothing, so that each may be answered twice. */
const READS = ["GET", "HEAD", "QUERY"];

/** A header's name, in lowercase, and its value. */
export type Header = readonly [name: string, value: string];

/** A request, as its caller signs it. */
export interface Asked {
  readonly method: string;
  /** The host it is for, with the port if it has one, and its path and query. */
  readonly line: Line;
  /** The headers the signature covers. */
  readonly headers: readonly Header[];
  readonly body: Bytes;
}

/** A URL's host, with the port if it names one, and its path and query. */
export type Line = readonly [host: string, target: string];

/** What `url` names, as a browser asks for it. */
export function lineOf(url: URL): Line {
  const [whole = ""] = url.href.split("#", 1);
  return [url.host, whole.slice(whole.indexOf("/", url.protocol.length + 2))];
}

/** What each origin's requests are signed for, once the node told. */
const told = new Map<string, Promise<string>>();

/** A host, as the node tells it. */
const HOST = /^[a-z0-9.-]+(:\d+)?$/;

/** Asks the node at `origin` which host requests to it are signed for. */
async function ask(origin: string): Promise<string> {
  const answer = await fetch(new URL("/.well-known/oleaph-host", origin));
  const host = answer.ok ? await answer.text() : "";
  // An app may answer every path with a page of its own.
  return HOST.test(host) ? host : new URL(origin).host;
}

/**
 * What a request to `url` is signed for: its line, but with the host of the
 * app's origin where the page is at a domain of the app's own. The node tells
 * that, once a page.
 */
export async function signedLineOf(url: URL): Promise<Line> {
  const [host, target] = lineOf(url);
  const page = globalThis.location;
  if (page === undefined || page.host !== host) {
    return [host, target];
  }
  const { origin } = page;
  let asked = told.get(origin);
  if (asked === undefined) {
    asked = ask(origin);
    told.set(origin, asked);
    // One that got no answer is asked again.
    asked.catch(() => told.delete(origin));
  }
  return [await asked, target];
}

/** `value` as a header carries it: a byte for each character. */
function latin1(value: string): Bytes {
  return Uint8Array.from(value, (character) => character.charCodeAt(0));
}

/** What the session key signs of a request of `principal` that expires at `expiry`. */
async function messageOf(
  principal: string,
  { method, line, headers, body }: Asked,
  expiry: bigint,
): Promise<Bytes> {
  const named = headers.flatMap(([name, value]) => [prefixed(utf8(name)), prefixed(latin1(value))]);
  return concat(
    DOMAIN,
    prefixed(principalBytes(principal)),
    ...[method, ...line].map((part) => prefixed(utf8(part))),
    new Uint8Array(await crypto.subtle.digest("SHA-256", body)),
    u64(expiry),
    ...(named.length > 0 ? [u32(headers.length), ...named] : []),
  );
}

/** What a [`Signer`] is made of, which IndexedDB can keep. */
export interface Speaking {
  /** Whom it signs as. */
  readonly principal: string;
  /** What lets the session key speak for them, encoded. */
  readonly chain: Bytes;
  readonly session: SessionKey;
  /** When that ends, in milliseconds since the Unix epoch: never, if nothing says. */
  readonly expires?: number;
}

/** Who signs a page's requests: a user, through a key the page holds. */
export class Signer {
  readonly #speaking: Speaking;

  constructor(speaking: Speaking) {
    this.#speaking = speaking;
  }

  /** Signs as `key` itself: a caller of its own, known to this device alone. */
  static of(key: SessionKey): Signer {
    const { algorithm, bytes } = key.public;
    // A chain that starts at a key, and has no delegations.
    const chain = concat(Uint8Array.of(0), tagged(algorithm, bytes), new Uint8Array(4));
    return new Signer({ principal: principalOf(key.public), chain, session: key });
  }

  /** Whom it signs as, as an app is told who calls. */
  get principal(): string {
    return this.#speaking.principal;
  }

  /** When the user has to sign in again, if ever. */
  get expires(): Date | undefined {
    const { expires } = this.#speaking;
    return expires === undefined ? undefined : new Date(expires);
  }

  /** What it is made of. */
  get speaking(): Speaking {
    return this.#speaking;
  }

  /** When `asked` expires if signed now, and the signature, encoded. */
  async sign(asked: Asked): Promise<readonly [expiry: bigint, signature: Bytes]> {
    const { session, expires } = this.#speaking;
    if (expires !== undefined && expires < Date.now()) {
      throw new DOMException("the session ended: sign in again", "InvalidStateError");
    }
    const expiry = BigInt(Date.now() + ON_ITS_WAY);
    const signature = await session.sign(await messageOf(this.principal, asked, expiry));
    return [expiry, tagged(session.public.algorithm, signature)];
  }

  /**
   * The request `fetch(input, init)` sends, signed: its method, host, path,
   * query and body, and each header a script can set, which are those an app
   * on a Byzantine fault tolerant space is shown.
   *
   * While the page's app gives some people another version, it says which one
   * the page is of, so that both are answered by the same.
   *
   * It is taken once, within a few minutes. One that may change something
   * gets an `idempotency-key` unless it has one: two requests alike, signed
   * in the same millisecond, would be taken for one.
   */
  async request(input: RequestInfo | URL, init?: RequestInit): Promise<Request> {
    const unsigned = new Request(input, init);
    const { method, redirect } = unsigned;
    const body = new Uint8Array(await unsigned.arrayBuffer());
    const headers = new Headers(unsigned.headers);
    OURS.forEach((name) => headers.delete(name));
    if (!READS.includes(method) && !headers.has("idempotency-key")) {
      headers.set("idempotency-key", crypto.randomUUID());
    }
    const url = new URL(unsigned.url);
    const person = personAt(url);
    if (person && !headers.has(PERSON)) {
      // A shard that believes no server does not take a cookie for it.
      headers.set(PERSON, person);
    }
    const covered = [...headers];
    const line = await signedLineOf(url);
    const [expiry, signature] = await this.sign({ method, line, headers: covered, body });
    headers.set("oleaph-chain", base64url(this.#speaking.chain));
    headers.set("oleaph-signature", base64url(signature));
    headers.set("oleaph-expiry", String(expiry));
    if (covered.length > 0) {
      headers.set("oleaph-headers", covered.map(([name]) => name).join(", "));
    }
    return new Request(unsigned, {
      headers,
      // A signature is of one URL: another would refuse it, and learn of it.
      redirect: redirect === "follow" ? "error" : redirect,
      ...(method === "GET" || method === "HEAD" ? {} : { body }),
    });
  }

  /** As the browser's `fetch`, signed: see [`Signer.request`]. */
  readonly fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> =>
    fetch(await this.request(input, init));

  /** Opens a WebSocket to `url`, each message of which it signs. */
  connect(url: string | URL): SignedSocket {
    return new SignedSocket(this, url);
  }
}
