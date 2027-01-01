/** Work on what others may write to meanwhile, tried again when they did. */

import { OleaphError } from "./error.ts";

/**
 * How many times work is tried before it gives up as `"conflict"`, and the
 * pauses between, in milliseconds, doubled up to the most: as the Rust client's
 * `Direct::change`.
 */
const TRIES = 96;
const FIRST_PAUSE = 1;
const MOST_PAUSE = 100;

/** Waits for `duration` milliseconds. */
export function pause(duration: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, duration));
}

/** What an attempt answers when another write came first. */
export class Outrun {
  readonly why: OleaphError;

  constructor(why: OleaphError) {
    this.why = why;
  }
}

/** Whether `error` says that another write came first. */
export function isConflict(error: unknown): error is OleaphError {
  return error instanceof OleaphError && error.code === "conflict";
}

/** What `attempt` answers, once no other write comes first. */
export async function retried<T>(attempt: () => Promise<T | Outrun>): Promise<T> {
  let rest = FIRST_PAUSE;
  for (let tried = 1; ; tried += 1) {
    const came = await attempt();
    if (!(came instanceof Outrun)) {
      return came;
    }
    if (tried === TRIES) {
      throw came.why;
    }
    await pause(rest);
    rest = Math.min(rest * 2, MOST_PAUSE);
  }
}
