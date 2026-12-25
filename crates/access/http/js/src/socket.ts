/** WebSockets each message of which its sender signs: the subprotocol `oleaph.signed`. */

import { type Bytes, concat, hex, u64, utf8 } from "./bytes.ts";
import { type Line, type Signer, signedLineOf } from "./signer.ts";

/** The subprotocol whose frames are signed. */
const SIGNED = "oleaph.signed";

const LINE = utf8("\r\n");

/** The event `kind` with `content`, as WebSocket-over-HTTP writes it. */
function event(kind: string, content: Uint8Array): Bytes {
  return concat(utf8(`${kind} ${content.length.toString(16)}`), LINE, content, LINE);
}

/** The frames of a connection, in turn: what signs each, and counts them. */
export class Frames {
  readonly #signer: Signer;
  readonly #line: Line | Promise<Line>;
  readonly #nonce: Bytes;
  #next = 0;

  /** Of a connection to `line`, which `nonce`, 16 random bytes, tells from the signer's others. */
  constructor(signer: Signer, line: Line | Promise<Line>, nonce: Bytes) {
    this.#signer = signer;
    this.#line = line;
    this.#nonce = nonce;
  }

  /** What the app calls the connection. */
  get id(): string {
    // The nonce is a number, whose lowest byte is the first.
    return `${this.#signer.principal}.${hex(this.#nonce.toReversed())}`;
  }

  /** The first frame, which says who opens the connection. */
  async opening(): Promise<Bytes> {
    const signed = await this.#signed(utf8("OPEN\r\n"));
    return concat(this.#nonce, this.#signer.speaking.chain, signed);
  }

  /** The frame that says `said`. */
  async say(said: string | Bytes): Promise<Bytes> {
    const body = typeof said === "string" ? event("TEXT", utf8(said)) : event("BINARY", said);
    return concat(await this.#signed(body), body);
  }

  /** The frame that closes the connection with `code` and `reason`. */
  async close(code: number, reason: string): Promise<Bytes> {
    const body = event("CLOSE", concat(Uint8Array.of(code >> 8, code & 0xff), utf8(reason)));
    return concat(await this.#signed(body), body);
  }

  /** The expiry and the signature of the next message, `body`. */
  async #signed(body: Bytes): Promise<Bytes> {
    const number = this.#next;
    this.#next += 1;
    const [expiry, signature] = await this.#signer.sign({
      method: "POST",
      line: await this.#line,
      headers: [
        ["connection-id", this.id],
        ["connection-message", String(number)],
        ["content-type", "application/websocket-events"],
      ],
      body,
    });
    return concat(u64(expiry), signature);
  }
}

/** The bytes of `data`, as they are now. */
function copied(data: ArrayBuffer | ArrayBufferView): Bytes {
  if (ArrayBuffer.isView(data)) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength).slice();
  }
  return new Uint8Array(data.slice(0));
}

/** The events of a [`SignedSocket`], by name. */
interface Events {
  readonly open: Event;
  readonly message: MessageEvent<string | ArrayBuffer>;
  readonly close: CloseEvent;
  readonly error: Event;
}

/**
 * A WebSocket whose messages are signed as they are sent.
 *
 * It tells of the browser's own events, `open`, `message`, `close` and
 * `error`, with bytes as `ArrayBuffer`s. It opens before the app has
 * accepted it: an app that does not closes it with `1008`.
 */
export class SignedSocket {
  readonly #socket: WebSocket;
  readonly #frames: Frames;
  /** Settles once all that was said is sent: frames go out in turn. */
  #sent: Promise<void>;

  constructor(signer: Signer, url: string | URL) {
    const to = new URL(url, globalThis.location?.href);
    to.protocol = to.protocol.replace("http", "ws");
    to.hash = "";
    this.#socket = new WebSocket(to, SIGNED);
    this.#socket.binaryType = "arraybuffer";
    this.#frames = new Frames(signer, signedLineOf(to), crypto.getRandomValues(new Uint8Array(16)));
    const opened = new Promise<void>((resolve) => {
      this.#socket.addEventListener("open", () => resolve(), { once: true });
    });
    // Signed once it is open, so that a slow network does not outlast it.
    this.#sent = opened;
    this.#send(() => this.#frames.opening());
  }

  /** What the app calls the connection. */
  get id(): string {
    return this.#frames.id;
  }

  /** The state of the browser's WebSocket. */
  get readyState(): number {
    return this.#socket.readyState;
  }

  addEventListener<Name extends keyof Events>(
    name: Name,
    listener: (event: Events[Name]) => void,
    options?: AddEventListenerOptions,
  ): void {
    this.#socket.addEventListener(name, listener as (event: Event) => void, options);
  }

  removeEventListener<Name extends keyof Events>(
    name: Name,
    listener: (event: Events[Name]) => void,
  ): void {
    this.#socket.removeEventListener(name, listener as (event: Event) => void);
  }

  /** Says `said`, once what was said before it is sent. */
  send(said: string | ArrayBuffer | ArrayBufferView): void {
    const kept = typeof said === "string" ? said : copied(said);
    this.#send(() => this.#frames.say(kept));
  }

  /** Closes the connection, once what was said is sent, and tells the app so. */
  close(code = 1000, reason = ""): void {
    if (this.#socket.readyState === WebSocket.CONNECTING) {
      this.#socket.close();
      return;
    }
    this.#send(() => this.#frames.close(code, reason));
    this.#sent = this.#sent.then(() => this.#socket.close());
  }

  /** Sends the frame `sign` makes, after those before it. */
  #send(sign: () => Promise<Bytes>): void {
    this.#sent = this.#sent
      .then(async () => {
        if (this.#socket.readyState === WebSocket.OPEN) {
          this.#socket.send(await sign());
        }
      })
      // A message left out would be followed by ones that do not check out.
      .catch(() => this.#socket.close(4000, "the message could not be signed"));
  }
}
