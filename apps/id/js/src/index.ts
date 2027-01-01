/**
 * Signs the visitors of a page in with Oleaph ID.
 *
 * Oleaph ID shows itself in a window of its own, and gives its word on a key that
 * this page made and keeps: the requests that the key signs are the person's, to the
 * space of this page and no other. See the README.
 */

import {
  encodedKey,
  forget,
  keep,
  recall,
  SessionKey,
  signedIn,
  type Signer,
  signOut,
} from "@oleaph/signer";

/** What the window says: `apps/id/web/src/sign-in.ts` has the other half. */
interface Message {
  readonly oleaph: "ready" | "sign-in" | "signed-in";
  readonly key?: unknown;
  readonly brand?: { readonly color?: string; readonly logo?: Blob };
  readonly issuer?: unknown;
  readonly audience?: unknown;
  readonly person?: unknown;
  readonly until?: unknown;
}

/** How to sign people in. */
export interface Options {
  /** Where the app is that signs them in, such as `https://id.example`. */
  readonly url: string | URL;
  /** How its window looks for your visitors. It shows the domain of your page all the same. */
  readonly brand?: Brand;
}

/** The looks of the window. */
export interface Brand {
  /** The colour of its main button, as `#rrggbb`. */
  readonly color?: string;
  /** Where your logo is, of 256 KiB at most: it is shown 40 pixels high. */
  readonly logo?: string | URL;
}

/** How long the window waits for the logo, in milliseconds: it does without a late one. */
const LOGO_WAITS = 2_000;

/** The picture at `url`, or none where it does not come. */
async function picture(url: string | URL): Promise<Blob | undefined> {
  try {
    const answer = await fetch(url, { signal: AbortSignal.timeout(LOGO_WAITS) });
    return answer.ok ? await answer.blob() : undefined;
  } catch {
    return undefined;
  }
}

/** The person closed the window, or said no. */
export class Cancelled extends Error {
  constructor() {
    super("nobody signed in");
    this.name = "Cancelled";
  }
}

/** How often to look whether the window is still there: no event tells. */
const LOOK = 300;

/** What the window looks like, in the middle of the page. */
function shape(): string {
  const [width, height] = [460, 640];
  const left = Math.max(0, screenX + (outerWidth - width) / 2);
  const top = Math.max(0, screenY + (outerHeight - height) / 2);
  return `popup,width=${width},height=${height},left=${left},top=${top}`;
}

const hex = (bytes: Uint8Array): string =>
  Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");

/** The person of 32 bytes that `text` writes. */
function personOf(text: string): Uint8Array<ArrayBuffer> {
  if (!/^[0-9a-f]{64}$/.test(text)) {
    throw new TypeError("the window named no person");
  }
  return Uint8Array.from(text.match(/../g) ?? [], (pair) => Number.parseInt(pair, 16));
}

/** Signs people in with the Oleaph ID at a URL. */
export class OleaphId {
  readonly #url: URL;
  readonly #brand: Brand;

  constructor({ url, brand = {} }: Options) {
    this.#url = new URL("/sign-in", url);
    this.#brand = brand;
  }

  /** What the page keeps its signer under: one for each place that signs people in. */
  get #name(): string {
    return `oleaph-id ${this.#url.origin}`;
  }

  /** Who is signed in on this page already, since an earlier visit too. */
  async signedIn(): Promise<Signer | undefined> {
    return recall(this.#name);
  }

  /**
   * Has the visitor sign in, in a window: call it as a button is clicked, before
   * anything is awaited, or the browser opens no window. Whoever signs as them from
   * then on, whom `signedIn` finds again until the word ends. {@link Cancelled} where
   * they close the window.
   */
  async signIn(): Promise<Signer> {
    const opened = globalThis.open(this.#url, "_blank", shape());
    if (opened === null) {
      throw new Error("the browser opens no window: call signIn as a button is clicked");
    }
    try {
      // What it says is listened to before the key is there, so that none is lost.
      const signer = await this.#talk(opened, SessionKey.generate());
      await keep(this.#name, signer);
      return signer;
    } finally {
      opened.close();
    }
  }

  /** Signs the visitor out, here and at the space's servers. */
  async signOut(): Promise<void> {
    const signer = await this.signedIn();
    await forget(this.#name);
    if (signer !== undefined) {
      await signOut(signer);
    }
  }

  async #talk(opened: Window, making: Promise<SessionKey>): Promise<Signer> {
    const { origin } = this.#url;
    const { color, logo } = this.#brand;
    const drawing = logo === undefined ? undefined : picture(logo);
    return new Promise((resolve, reject) => {
      const done = new AbortController();
      const end = (act: () => void): void => {
        done.abort();
        act();
      };
      const hear = async ({ source, origin: from, data }: MessageEvent<Message>): Promise<void> => {
        if (source !== opened || from !== origin) {
          return;
        }
        const session = await making;
        if (data?.oleaph === "ready") {
          const key = hex(encodedKey(session));
          const drawn = await drawing;
          const brand = {
            ...(color === undefined ? {} : { color }),
            ...(drawn === undefined ? {} : { logo: drawn }),
          };
          opened.postMessage({ oleaph: "sign-in", key, brand } satisfies Message, origin);
        } else if (data?.oleaph === "signed-in") {
          const signer = signerOf(session, data);
          end(() => resolve(signer));
        }
      };
      const { signal } = done;
      const failed = (error: unknown): void => end(() => reject(error));
      addEventListener("message", (event) => void hear(event).catch(failed), { signal });
      const look = setInterval(() => {
        if (opened.closed) {
          // What it said last may still be on its way.
          setTimeout(() => end(() => reject(new Cancelled())), LOOK);
          clearInterval(look);
        }
      }, LOOK);
      signal.addEventListener("abort", () => clearInterval(look));
    });
  }
}

/** Who signs with `session`, as the window's last message says. */
function signerOf(session: SessionKey, { issuer, audience, person, until }: Message): Signer {
  if (
    typeof issuer !== "string" ||
    typeof audience !== "string" ||
    typeof person !== "string" ||
    typeof until !== "number"
  ) {
    throw new TypeError("the window said nothing of who signed in");
  }
  return signedIn(session, { issuer, audience, person: personOf(person), until });
}
