/** Calls under way on the native side: the other side of `src/answers.rs`. */

import { type ErrorCode, OleaphError } from "./error.ts";
import { Answer } from "./frame.ts";

/** How often the timer that holds the program open fires: never, in effect. */
const NEVER = 2 ** 31 - 1;

/** Who waits for a call. */
type Waiter = {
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

  /**
   * The bytes that answer the call `begin` makes with the number it is
   * given, or nothing: a view of what other calls were answered as well, to
   * read at once and not to keep.
   */
  answer(begin: (id: number) => void): Promise<Uint8Array | undefined> {
    const id = this.#next;
    this.#next = (id + 1) >>> 0;
    begin(id);
    return new Promise((resolve, reject) => {
      this.#waiters.set(id, { resolve, reject });
      this.#open ??= setInterval(() => {}, NEVER);
    });
  }

  /** The frame that answers the call `begin` makes. */
  async read(begin: (id: number) => void): Promise<Answer> {
    return new Answer((await this.answer(begin)) ?? new Uint8Array());
  }

  /** Settles the calls that `frame` answers. */
  readonly take = (frame: Uint8Array): void => {
    const read = new Answer(frame);
    while (read.more) {
      this.#settle(read.unsigned(), read);
    }
    if (this.#waiters.size === 0) {
      clearInterval(this.#open);
      this.#open = undefined;
    }
  };

  /** Settles the call `id` with the answer `read` is at. */
  #settle(id: number, read: Answer): void {
    const waiter = this.#waiters.get(id);
    this.#waiters.delete(id);
    if (read.failed()) {
      const [code, message] = [read.text() as ErrorCode, read.text()];
      waiter?.reject(new OleaphError(code, message));
    } else {
      waiter?.resolve(read.held());
    }
  }
}
