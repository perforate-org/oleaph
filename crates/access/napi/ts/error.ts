/** What goes wrong between a client and its cluster. */

/**
 * The kinds of failure: `Code` in `driver/src/failure.rs` says what each means,
 * and lists the same.
 *
 * After `"uncertain"` the write may have applied: read before writing it
 * again. After `"unanswered"` nothing was written. After `"unheard"` a
 * query's changes are made, and only its answer was lost: never run it again.
 */
export type Code =
  | "invalid"
  | "closed"
  | "io"
  | "unanswered"
  | "no-namespace"
  | "unanchored"
  | "taken"
  | "not-an-integer"
  | "overflow"
  | "out-of-bounds"
  | "outdated"
  | "contended"
  | "scattered"
  | "no-node"
  | "mistyped"
  | "full"
  | "unsettled"
  | "faulted"
  | "uncertain"
  | "unheard"
  | "refused"
  | "failed";

/** A call that failed: `code` says how. */
export class OleaphError extends Error {
  readonly code: Code;

  constructor(code: Code, message: string, options?: ErrorOptions) {
    super(message, options);
    this.name = "OleaphError";
    this.code = code;
  }
}

/**
 * `error` as an {@link OleaphError}: the native side fails with a plain
 * `Error` whose `code` is ours.
 */
function ours(error: unknown): OleaphError {
  const { code, message } = error as { code: Code; message: string };
  return new OleaphError(code, message, { cause: error });
}

/** What `call` answers, its failure thrown as an {@link OleaphError}. */
export async function answered<T>(call: Promise<T>): Promise<T> {
  try {
    return await call;
  } catch (error) {
    throw ours(error);
  }
}

/** What `call` returns at once, its failure thrown as {@link answered} does. */
export function returned<T>(call: () => T): T {
  try {
    return call();
  } catch (error) {
    throw ours(error);
  }
}
