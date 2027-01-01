/** Requests to the nodes behind one host: the other side of `remote/src/lib.rs`. */

import { Reader } from "@oleaph/data/wire";

import { pause } from "../again.ts";
import type { Calls } from "../calls.ts";
import { OleaphError } from "../error.ts";
import { type Act, type Asked, Door, failed, type Frames, opened, READS } from "./door.ts";
import { type Pass, type Shows, shown } from "./key.ts";
import { Transaction } from "./talk.ts";

/** What the bodies of requests and answers are. */
export const KIND = "application/x-oleaph";

/**
 * How many times a read is asked before it fails as `"unavailable"`, and the
 * first pause between, in milliseconds, which doubles.
 */
const TRIES = 4;
const PAUSE = 100;

/**
 * How long nothing may come, in milliseconds, before the connection counts as
 * lost: a node says every ten seconds that it is there.
 */
const SILENT = 35_000;

/** What `response` says that is no answer of a node's. */
export async function stranger(response: Response): Promise<string> {
  await response.body?.cancel();
  return (
    `the server answered ${response.status}: is it a node that was started with ` +
    "`--http` or `--https`, and with `--client` or `--http-gql`?"
  );
}

/** The frames of one response, each after its length. */
export class Parts implements Frames {
  readonly #body: ReadableStreamDefaultReader<Uint8Array>;
  readonly #stop: AbortController;
  /** What came of the next frames. */
  #came: Uint8Array = new Uint8Array();

  constructor(body: ReadableStream<Uint8Array>, stop: AbortController) {
    this.#body = body.getReader();
    this.#stop = stop;
  }

  async next(): Promise<Uint8Array> {
    const frame = await this.more();
    if (frame === undefined) {
      throw new OleaphError("unavailable", "the connection ended before the answer did");
    }
    return frame;
  }

  /** The next frame, unless the last one came. */
  async more(): Promise<Uint8Array | undefined> {
    while (true) {
      const length = await this.#take(4);
      if (length === undefined) {
        return undefined;
      }
      const frame = await this.#take(new Reader(length).unsigned());
      if (frame?.length !== 0) {
        return frame;
      }
    }
  }

  /** The next `length` bytes, which are nobody else's, unless it ends before. */
  async #take(length: number): Promise<Uint8Array | undefined> {
    const parts = [this.#came];
    let held = this.#came.length;
    while (held < length) {
      const part = await this.#more();
      if (part === undefined) {
        return undefined;
      }
      parts.push(part);
      held += part.length;
    }
    const whole = new Uint8Array(held);
    parts.reduce((at, part) => (whole.set(part, at), at + part.length), 0);
    this.#came = whole.subarray(length);
    return whole.slice(0, length);
  }

  async #more(): Promise<Uint8Array | undefined> {
    const silent = setTimeout(() => this.#stop.abort(), SILENT);
    try {
      return (await this.#body.read()).value;
    } finally {
      clearTimeout(silent);
    }
  }
}

/** The nodes behind one host, whose word is taken. */
export class Posted extends Door {
  readonly #base: URL;
  /** Who asks, if they show who they are. */
  readonly #who: Shows | undefined;
  #pass: Pass | undefined;
  /** The pass that a node here has seen the grant of. */
  #seen: Pass | undefined;

  constructor(base: URL, who: Shows | undefined, calls: Calls) {
    super(calls);
    this.#base = base;
    this.#who = who;
  }

  /** The frame that a node answers `asked` with. */
  async once(given: Asked, signal?: AbortSignal): Promise<Uint8Array> {
    const reads = (READS as readonly Act[]).includes(given.act);
    const asked = given.act === "query" ? { ...given, once: this.#who?.once() } : given;
    for (let tried = 1; ; tried += 1) {
      let status: number | undefined;
      try {
        const response = await this.post(asked, signal);
        status = response.status;
        if (response.headers.get("content-type") === KIND) {
          return new Uint8Array(await response.arrayBuffer());
        }
        throw new OleaphError("unavailable", await stranger(response));
      } catch (error) {
        const { code, message } = failed(error);
        const refused = status !== undefined && status < 500;
        if (code !== "unavailable" || refused || signal?.aborted) {
          throw error;
        }
        const last = tried === TRIES;
        if (!reads && (last || asked.once === undefined)) {
          throw new OleaphError("unknown-result", message, { cause: error });
        }
        if (last) {
          throw error;
        }
        await pause(PAUSE * 2 ** (tried - 1));
      }
    }
  }

  async frames(asked: Asked, stop: AbortController): Promise<Frames> {
    const response = await this.post(asked, stop.signal);
    if (response.status !== 200 || response.body === null) {
      if (response.headers.get("content-type") === KIND) {
        opened(new Uint8Array(await response.arrayBuffer()));
      }
      throw new OleaphError("unavailable", await stranger(response));
    }
    return new Parts(response.body, stop);
  }

  /** What a node responds to `asked`, once it knows who asks. */
  async post({ space, act, body, user, once }: Asked, signal?: AbortSignal): Promise<Response> {
    this.check();
    const pass = await this.pass();
    const ask = (whole: boolean) =>
      fetch(this.#at(space, act), {
        method: "POST",
        headers: {
          "content-type": KIND,
          ...(pass && shown(pass, whole)),
          ...(user === undefined ? {} : { "oleaph-user": user }),
          ...(once === undefined ? {} : { "oleaph-once": once }),
        },
        body: body as Uint8Array<ArrayBuffer>,
        redirect: "manual",
        signal: signal ?? null,
      });
    const known = pass !== undefined && this.#seen === pass;
    let response = await ask(!known);
    if (response.status === 401 && known) {
      // Another node than before, which has not seen the grant.
      await response.body?.cancel();
      response = await ask(true);
    }
    if (response.ok) {
      this.#seen = pass;
    }
    return response;
  }

  /** What whoever asks shows here now, if they show anything. */
  async pass(): Promise<Pass | undefined> {
    if (this.#who === undefined) {
      return undefined;
    }
    const held = this.#pass;
    if (held !== undefined && Date.now() < held.until) {
      return held;
    }
    // Two calls at once may each make one: what a request at the edge began,
    // another must not wait for.
    return (this.#pass = await this.#who.pass(this.#base.host));
  }

  transact(space: string): Transaction {
    return new Transaction(this, space);
  }

  /** The connection of a transaction of the space named `space`. */
  socket(space: string): WebSocket {
    this.check();
    const at = this.#at(space, "transact");
    at.protocol = at.protocol === "https:" ? "wss:" : "ws:";
    return new WebSocket(at);
  }

  #at(space: string, act: string): URL {
    return new URL(`/_db/${space}/${act}`, this.#base);
  }
}

