/** A transaction, over a `WebSocket` of its own: the other side of `remote/src/talk.rs`. */

import { Reader, Writer } from "@oleaph/data/wire";

import type * as binding from "../binding.ts";
import { type ErrorCode, OleaphError } from "../error.ts";
import { failed, opened, timed } from "./door.ts";
import type { Posted } from "./posted.ts";

/** The tags of what is asked. */
export const VALUES = 0;
export const RANGE = 1;
export const QUERY = 2;
export const COMMIT = 3;
export const VERIFY = 4;

const NOTHING = new Uint8Array();

export class Transaction implements binding.Transaction {
  readonly #door: Posted;
  readonly #socket: WebSocket;
  /** What is asked before the node listens. */
  #waiting: Uint8Array[] | undefined = [];
  /** Whether the node said if the client was let in. */
  #heard = false;
  /** The calls under way, and what each asks. */
  readonly #calls = new Map<number, number>();
  /** Why nothing more is answered. */
  #ended: { readonly code: ErrorCode; readonly why: string } | undefined;

  constructor(door: Posted, space: string) {
    this.#door = door;
    // Made at once, so that the connection opens while the client signs.
    const pass = door.pass();
    pass.catch(() => {});
    this.#socket = door.socket(space);
    this.#socket.binaryType = "arraybuffer";
    this.#socket.addEventListener("open", () => void this.#open(pass));
    this.#socket.addEventListener("message", ({ data }) => this.#hear(new Uint8Array(data)));
    this.#socket.addEventListener("close", () => {
      this.#end("unavailable", "the connection of the transaction ended");
    });
  }

  async #open(pass: ReturnType<Posted["pass"]>): Promise<void> {
    try {
      const shown = await pass;
      if (shown === undefined) {
        throw new OleaphError("unauthenticated", "a transaction is a program's, which has a key");
      }
      const { token, grant } = shown;
      this.#send(new Writer().bytes(token).raw(grant).frame);
      const waiting = this.#waiting ?? [];
      this.#waiting = undefined;
      waiting.forEach((message) => this.#send(message));
    } catch (error) {
      const { code, message } = failed(error);
      this.#end(code, message);
      this.#socket.close();
    }
  }

  #send(message: Uint8Array): void {
    this.#socket.send(message as Uint8Array<ArrayBuffer>);
  }

  /** Hears `frame`: whether the client was let in, then the answer to each call. */
  #hear(frame: Uint8Array): void {
    if (!this.#heard) {
      this.#heard = true;
      try {
        opened(frame);
      } catch (error) {
        const { code, message } = failed(error);
        this.#end(code, message);
      }
      return;
    }
    const id = new Reader(frame).unsigned();
    const act = this.#calls.get(id);
    this.#calls.delete(id);
    if (act === QUERY) {
      this.#door.settle(id, () => timed(Promise.resolve(frame)));
    } else {
      this.#door.take(frame);
    }
  }

  #end(code: ErrorCode, why: string): void {
    this.#ended ??= { code, why };
    for (const [id, act] of this.#calls) {
      this.#fail(id, act);
    }
    this.#calls.clear();
  }

  /** Fails the call `id`, which asked for `act`, as the transaction ended. */
  #fail(id: number, act: number): void {
    const { code, why } = this.#ended ?? { code: "internal", why: "the transaction goes on" };
    // A commit that was sent may have been made.
    const lost = act === COMMIT && code === "unavailable" && this.#waiting === undefined;
    this.#door.fail(id, lost ? "unknown-result" : code, why);
  }

  #ask(id: number, act: number, writes: Uint8Array, rest: Uint8Array): void {
    if (this.#ended !== undefined) {
      // Later, as every answer comes: who asks does not wait for it yet.
      queueMicrotask(() => this.#fail(id, act));
      return;
    }
    const message = new Writer().unsigned(id).byte(act).bytes(writes).raw(rest).frame;
    this.#calls.set(id, act);
    if (this.#waiting === undefined) {
      this.#send(message);
    } else {
      this.#waiting.push(message);
    }
  }

  getMany(id: number, writes: Uint8Array, keys: Uint8Array): void {
    this.#ask(id, VALUES, writes, keys);
  }

  range(id: number, writes: Uint8Array, asked: Uint8Array): void {
    this.#ask(id, RANGE, writes, asked);
  }

  query(id: number, writes: Uint8Array, asked: Uint8Array): void {
    this.#ask(id, QUERY, writes, asked);
  }

  commit(id: number, writes: Uint8Array): void {
    this.#ask(id, COMMIT, writes, NOTHING);
  }

  verify(id: number): void {
    this.#ask(id, VERIFY, NOTHING, NOTHING);
  }

  close(): void {
    this.#socket.close();
  }
}
