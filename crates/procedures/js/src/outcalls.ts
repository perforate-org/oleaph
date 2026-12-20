/** What an update may send beyond its call: requests, messages and timers. */

import type { Method } from "oleaph:db/outcalls@0.1.0";

export type { Method };

/** Where the reply to what an update sends goes. */
export type Handling = {
  /** The procedure of the same app the reply is given to. */
  handler: string;
  /** The key prefixes that procedure declares: none, its whole space. */
  prefixes?: Uint8Array[];
  /** What it is given along with the reply. */
  context?: Uint8Array;
};

/** An HTTP request an update sends: its answer goes to `handler`. */
export type Request = Handling & {
  method: Method;
  url: string;
  headers?: Array<[string, Uint8Array]>;
  body?: Uint8Array;
  /** The most bytes of the response's body to take. */
  limit: number;
};

/** A call of a procedure of another app: its reply goes to `handler`. */
export type Message = Handling & {
  app: string;
  procedure: string;
  /** The key prefixes of its app's space that procedure declares. */
  keys?: Uint8Array[];
  args?: Uint8Array[];
};

/** A call of `handler` once the shard's clock reaches `at`, in milliseconds. */
export type Timer = Handling & { at: bigint };

/** What every record leaves out, filled in. */
export function handled(handling: Handling): Required<Handling> {
  return {
    handler: handling.handler,
    prefixes: handling.prefixes ?? [],
    context: handling.context ?? new Uint8Array(),
  };
}
