/** What goes wrong between a client and its cluster. */

/**
 * The kinds of failure: `Code` in `driver/src/failure.rs` says what each means,
 * and lists the same.
 *
 * After `"unknown-result"` the write may have applied: read before writing it
 * again. After `"unavailable"` nothing was written. After `"result-lost"` a
 * query's changes are made, and only its answer was lost: never run it again.
 */
export type ErrorCode =
  | "invalid-argument"
  | "closed"
  | "io"
  | "unavailable"
  | "incompatible-release"
  | "unauthenticated"
  | "space-not-found"
  | "missing-charter"
  | "already-exists"
  | "not-an-integer"
  | "out-of-range"
  | "conflict"
  | "cross-shard"
  | "node-not-found"
  | "type-mismatch"
  | "constraint-violation"
  | "limit-exceeded"
  | "snapshot-expired"
  | "query-failed"
  | "unknown-result"
  | "result-lost"
  | "rejected"
  | "internal";

/** A call that failed: `code` says how, and `message` why. */
export class OleaphError extends Error {
  readonly code: ErrorCode;

  constructor(code: ErrorCode, message: string, options?: ErrorOptions) {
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
  const { code, message } = error as { code: ErrorCode; message: string };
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
