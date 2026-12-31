/** What every call takes last. */
export type CallOptions = {
  /**
   * Gives the call up when it aborts: the call fails with the signal's `reason`
   * at once. `AbortSignal.timeout(500)` gives it half a second.
   *
   * What reads is stopped. A write given up may still apply, as one that fails
   * as `"unknown-result"`.
   */
  readonly signal?: AbortSignal | undefined;
};

/**
 * What the work that `begin` begins ends with, unless `signal` aborts first:
 * then `late` is given what it ends with after all.
 */
export async function unlessAborted<T>(
  begin: () => Promise<T>,
  { signal }: CallOptions,
  late: (came: T) => void = () => {},
): Promise<T> {
  if (signal === undefined) {
    return begin();
  }
  signal.throwIfAborted();
  const work = begin();
  let abort = () => {};
  const aborted = new Promise<never>((_, reject) => {
    abort = () => {
      work.then(late, () => {});
      reject(signal.reason);
    };
  });
  signal.addEventListener("abort", abort);
  try {
    return await Promise.race([aborted, work]);
  } finally {
    signal.removeEventListener("abort", abort);
  }
}
