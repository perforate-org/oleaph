/**
 * What the native side answers calls with: the other side of
 * `driver/src/frame.rs`. One buffer goes over for a call and one comes back,
 * whatever it reads or writes.
 */

import { Reader } from "@oleaph/data/wire";

/** What says whether a value follows, or a failure. */
const NONE = 0;
const FAILED = 2;

/** Reads the frame that answers a call. */
export class Answer extends Reader {
  /** Whether a failure is next: it is read past if so. */
  failed(): boolean {
    const failed = this.next === FAILED;
    if (failed) this.byte();
    return failed;
  }

  /** Bytes, or nothing. */
  held(): Uint8Array | undefined {
    return this.byte() === NONE ? undefined : this.bytes();
  }
}
