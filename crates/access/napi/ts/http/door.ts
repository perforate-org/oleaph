/** What the calls of a client that speaks HTTP go through: a cluster, until it is left. */

import { loadTemporal } from "@oleaph/data/wire";

import type * as binding from "../binding.ts";
import type { Calls } from "../calls.ts";
import { type ErrorCode, OleaphError } from "../error.ts";
import { Answer } from "../frame.ts";

/** The acts that change nothing, so that they may be asked again. */
export const READS = [
  "get", "expiring", "values", "range", "page", "look", "then", "rows", "live",
] as const;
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

/**
 * What `answer` comes to, which may hold dates and times: once there is a
 * `Temporal` to read them as.
 */
export async function timed<T>(answer: Promise<T>): Promise<T> {
  const [came] = await Promise.all([answer, loadTemporal()]);
  return came;
}

/** An answer that comes bit by bit. */
export interface Frames {
  /** The next frame, which is nobody else's. */
  next(): Promise<Uint8Array>;
}

/** A cluster, and what the calls to it go by. */
export abstract class Door {
  readonly #calls: Calls;
  /** What stops each call that may be stopped, until it ended. */
  readonly #stops = new Map<number, AbortController>();
  #closed = false;

  constructor(calls: Calls) {
    this.#calls = calls;
  }

  /** The frame that `asked` is answered with. */
  abstract once(asked: Asked, signal?: AbortSignal): Promise<Uint8Array>;

  /** The frames that `asked` is answered with, until `stop` aborts. */
  abstract frames(asked: Asked, stop: AbortController): Promise<Frames>;

  /** Opens a transaction of the space named `space`. */
  abstract transact(space: string): binding.Transaction;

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
    this.settle(id, (signal) => {
      const answer = this.once(kept, signal);
      return kept.act === "query" ? timed(answer) : answer;
    });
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

  /** Hands `frame`, the answers of calls, to those who wait for them. */
  take(frame: Uint8Array): void {
    this.#calls.take(frame);
  }

  /** Fails the call `id` as `code`, for `why`. */
  fail(id: number, code: ErrorCode, why: string): void {
    this.#calls.fail(id, new OleaphError(code, why));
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
