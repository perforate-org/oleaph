/** Requests to the nodes behind one host: the other side of `remote/src/lib.rs`. */

import { pause } from "../again.ts";
import type { Calls } from "../calls.ts";
import { type ErrorCode, OleaphError } from "../error.ts";
import { Answer } from "../frame.ts";
import { type Pass, type Shows, shown } from "./key.ts";

/** What the bodies of requests and answers are. */
const KIND = "application/x-oleaph";

/**
 * How many times a read is asked before it fails as `"unavailable"`, and the
 * first pause between, in milliseconds, which doubles.
 */
const TRIES = 4;
const PAUSE = 100;

/** The acts that change nothing, so that they may be asked again. */
const READS = ["get", "values", "range", "page", "look", "then", "rows", "live"] as const;
type Read = (typeof READS)[number];
export type Act = Read | "write" | "rewrite" | "query";

/** What is asked: `body`, of the space named `space`, for `user` if it is one's. */
export type Asked = {
  readonly space: string;
  readonly act: Act;
  readonly body: Uint8Array;
  readonly user?: string | undefined;
  /** What it goes by if it may come again, and is to change something once. */
  readonly once?: string | undefined;
};

/** `error`, as what a call fails with. */
export function failed(error: unknown): OleaphError {
  if (error instanceof OleaphError) return error;
  return new OleaphError("unavailable", error instanceof Error ? error.message : String(error), {
    cause: error,
  });
}

/** What `response` says that is no answer of a node's. */
async function stranger(response: Response): Promise<string> {
  await response.body?.cancel();
  return (
    `the server answered ${response.status}: is it a node that was started with ` +
    "`--http` or `--https`, and with `--client` or `--http-gql`?"
  );
}

/** The nodes behind one host, and what the calls to them go by. */
export class Door {
  readonly #base: URL;
  /** Who asks, if they show who they are. */
  readonly #who: Shows | undefined;
  readonly #calls: Calls;
  #pass: Pass | undefined;
  /** The pass that a node here has seen the grant of. */
  #seen: Pass | undefined;
  /** What stops each call that may be stopped, until it ended. */
  readonly #stops = new Map<number, AbortController>();
  #closed = false;

  constructor(base: URL, who: Shows | undefined, calls: Calls) {
    this.#base = base;
    this.#who = who;
    this.#calls = calls;
  }

  stoppable(id: number): void {
    this.#stops.set(id, new AbortController());
  }

  stop(id: number): void {
    this.#stops.get(id)?.abort();
    this.#stops.delete(id);
  }

  close(): void {
    this.#closed = true;
  }

  /** Fails if the cluster was left. */
  check(): void {
    if (this.#closed) {
      throw new OleaphError("closed", "the cluster was closed");
    }
  }

  /** Answers the call `id` with what a node answers `asked`. */
  call(id: number, asked: Asked): void {
    // What is asked is whose it was once the caller goes on.
    const kept = { ...asked, body: asked.body.slice() };
    this.settle(id, (signal) => this.once(kept, signal));
  }

  /** Answers the call `id` with what `work` comes to, a frame. */
  settle(id: number, work: (signal: AbortSignal | undefined) => Promise<Uint8Array>): void {
    work(this.#stops.get(id)?.signal).then(
      (frame) => {
        // What came is in the place of the number that a node does not know.
        new DataView(frame.buffer, frame.byteOffset).setUint32(0, id, true);
        this.#calls.take(frame);
      },
      (error: unknown) => this.#calls.fail(id, failed(error)),
    ).finally(() => this.#stops.delete(id));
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

  /** Opens a transaction of the space named `space`. */
  socket(space: string): WebSocket {
    this.check();
    const at = this.#at(space, "transact");
    at.protocol = at.protocol === "https:" ? "wss:" : "ws:";
    return new WebSocket(at);
  }

  /** Hands `frame`, the answers of calls, to those who wait for them. */
  take(frame: Uint8Array): void {
    this.#calls.take(frame);
  }

  /** Fails the call `id` as `code`, for `why`. */
  fail(id: number, code: ErrorCode, why: string): void {
    this.#calls.fail(id, new OleaphError(code, why));
  }

  #at(space: string, act: string): URL {
    return new URL(`/_db/${space}/${act}`, this.#base);
  }
}

/** What the frame `answer` holds, whose failure is thrown. */
export function opened(answer: Uint8Array): Uint8Array | undefined {
  const read = new Answer(answer);
  read.unsigned();
  if (read.failed()) {
    throw new OleaphError(read.text() as ErrorCode, read.text());
  }
  return read.held();
}
