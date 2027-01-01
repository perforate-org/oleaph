/** Calls under way: the other side of the native half's `src/answers.rs`, and of `http/`. */

import type * as binding from "./binding.ts";
import { type ErrorCode, OleaphError } from "./error.ts";
import { Answer } from "./frame.ts";
import type { CallOptions } from "./options.ts";

/** Who waits for a call. */
type Waiter = {
  /** Listens to the signal no more that gives the call up, if one does. */
  settled?: () => void;
  resolve(held: Uint8Array | undefined): void;
  reject(error: OleaphError): void;
};

/** What the calls of a cluster rely on where they are made. */
export type Around = {
  /**
   * Keeps the program up until what it returns is called, where what answers
   * calls does not.
   */
  readonly open?: () => () => void;
  /** The query `text` of `language` with a `?` for each value in it. */
  readonly shape?: (language: string, text: string) => string;
};

/**
 * The calls of one cluster that wait for their answers. The program stays
 * up while there are any.
 */
export class Calls {
  readonly #waiters = new Map<number, Waiter>();
  #next = 0;
  readonly #around: Around;
  #rested: (() => void) | undefined;

  /** What stops a call that is given up. */
  cluster: Pick<binding.Cluster, "stoppable" | "stop"> | undefined;

  constructor(around: Around = {}) {
    this.#around = around;
  }

  /** What `text`, a query of `language`, asks without its values, if that can be told. */
  shape(language: string, text: string): string | undefined {
    return this.#around.shape?.(language, text);
  }

  /**
   * The bytes that answer the call `begin` makes with the number it is
   * given, or nothing: a view of what other calls were answered as well, to
   * read at once and not to keep.
   */
  answer(
    begin: (id: number) => void,
    { signal }: CallOptions = {},
  ): Promise<Uint8Array | undefined> {
    if (signal?.aborted) {
      return Promise.reject(signal.reason);
    }
    const id = this.#next;
    this.#next = (id + 1) >>> 0;
    if (signal !== undefined) {
      this.cluster?.stoppable(id);
    }
    begin(id);
    return new Promise((resolve, reject) => {
      const waiter: Waiter = { resolve, reject };
      this.#waiters.set(id, waiter);
      this.#rested ??= this.#around.open?.();
      if (signal !== undefined) {
        const abort = () => {
          this.cluster?.stop(id);
          this.#waiters.delete(id);
          this.#rest();
          reject(signal.reason);
        };
        signal.addEventListener("abort", abort, { once: true });
        waiter.settled = () => signal.removeEventListener("abort", abort);
      }
    });
  }

  /** The frame that answers the call `begin` makes. */
  async read(begin: (id: number) => void, options?: CallOptions): Promise<Answer> {
    return new Answer((await this.answer(begin, options)) ?? new Uint8Array());
  }

  /** Settles the calls that `frame` answers. */
  readonly take = (frame: Uint8Array): void => {
    const read = new Answer(frame);
    while (read.more) {
      this.#settle(read.unsigned(), read);
    }
    this.#rest();
  };

  /** Fails the call `id`, if somebody waits for it. */
  fail(id: number, error: OleaphError): void {
    const waiter = this.#waiters.get(id);
    this.#waiters.delete(id);
    waiter?.settled?.();
    waiter?.reject(error);
    this.#rest();
  }

  /** Lets the program end if no call is under way. */
  #rest(): void {
    if (this.#waiters.size === 0) {
      this.#rested?.();
      this.#rested = undefined;
    }
  }

  /** Settles the call `id` with the answer `read` is at. */
  #settle(id: number, read: Answer): void {
    const waiter = this.#waiters.get(id);
    this.#waiters.delete(id);
    waiter?.settled?.();
    if (read.failed()) {
      const [code, message] = [read.text() as ErrorCode, read.text()];
      waiter?.reject(new OleaphError(code, message));
    } else {
      // Read also for a call given up: the next answer follows it.
      const held = read.held();
      waiter?.resolve(held);
    }
  }
}
