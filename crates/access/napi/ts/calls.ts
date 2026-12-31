/** Calls under way on the native side: the other side of `src/answers.rs`. */

import type * as native from "../native/binding.cjs";
import { type ErrorCode, OleaphError } from "./error.ts";
import { Answer } from "./frame.ts";
import type { CallOptions } from "./options.ts";

/** How often the timer that holds the program open fires: never, in effect. */
const NEVER = 2 ** 31 - 1;

/** Who waits for a call. */
type Waiter = {
  /** Listens to the signal no more that gives the call up, if one does. */
  settled?: () => void;
  resolve(held: Uint8Array | undefined): void;
  reject(error: OleaphError): void;
};

/**
 * The calls of one cluster that wait for their answers. The program stays
 * up while there are any.
 */
export class Calls {
  readonly #waiters = new Map<number, Waiter>();
  #next = 0;
  #open: NodeJS.Timeout | undefined;

  /** What stops a call that is given up. */
  cluster: Pick<native.Cluster, "stoppable" | "stop"> | undefined;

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
      this.#open ??= setInterval(() => {}, NEVER);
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

  /** Lets the program end if no call is under way. */
  #rest(): void {
    if (this.#waiters.size === 0) {
      clearInterval(this.#open);
      this.#open = undefined;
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
