/**
 * What the procedure an outcall, a message or a timer names is called with:
 * its context, then a tag saying what came of it.
 */

import { Failed } from "./call.ts";

/** Why an outcall or a message got no answer. */
export type Unanswered =
  | "timed-out"
  | "forbidden"
  | "too-large"
  | "failed"
  | "refused"
  | "expired"
  | "unknown"
  | "disagreed"
  | "given-up";

const UNANSWERED: Record<number, Unanswered> = {
  1: "timed-out",
  2: "forbidden",
  3: "too-large",
  4: "failed",
  5: "refused",
  6: "expired",
  10: "unknown",
  11: "disagreed",
  12: "given-up",
};

const REPLIED = 7;
const REPLY_FAILED = 8;
const FIRED = 9;

/** A timer's firing. */
export type Fired = { context: Uint8Array };

/** A response to an outcall. */
export type Response = {
  status: number;
  body: Uint8Array;
  headers: Array<[Uint8Array, Uint8Array]>;
};

/** What an outcall came to. */
export type Answer = {
  context: Uint8Array;
  fetched: { ok: true; response: Response } | { ok: false; why: Unanswered };
};

/** What a message came to. */
export type Reply = {
  context: Uint8Array;
  replied:
    | { ok: true; returned: "replied" | "failed"; said: Uint8Array }
    | { ok: false; why: Unanswered };
};

function only(tag: Uint8Array): number | undefined {
  return tag.length === 1 ? tag[0] : undefined;
}

/** The firing `args` carry. */
export function fired(args: readonly Uint8Array[]): Fired {
  const [context, tag] = args;
  if (args.length !== 2 || context === undefined || tag === undefined || only(tag) !== FIRED) {
    throw new Failed("the call carries no timer");
  }
  return { context };
}

/** The answer `args` carry. */
export function answer(args: readonly Uint8Array[]): Answer {
  const not = () => new Failed("the call carries no answer");
  const [context, status, body, ...headers] = args;
  if (context === undefined || status === undefined) throw not();
  if (status.length === 3 && status[0] === 0) {
    if (body === undefined || headers.length % 2 !== 0) throw not();
    const pairs: Array<[Uint8Array, Uint8Array]> = [];
    for (let at = 0; at < headers.length; at += 2) {
      pairs.push([headers[at] as Uint8Array, headers[at + 1] as Uint8Array]);
    }
    const code = ((status[1] as number) << 8) | (status[2] as number);
    return { context, fetched: { ok: true, response: { status: code, body, headers: pairs } } };
  }
  const why = UNANSWERED[only(status) ?? -1];
  if (why === undefined) throw not();
  return { context, fetched: { ok: false, why } };
}

/** The reply `args` carry. */
export function reply(args: readonly Uint8Array[]): Reply {
  const not = () => new Failed("the call carries no reply");
  const [context, tag, said] = args;
  if (context === undefined || tag === undefined) throw not();
  const kind = only(tag);
  if ((kind === REPLIED || kind === REPLY_FAILED) && said !== undefined && args.length === 3) {
    const returned = kind === REPLIED ? "replied" : "failed";
    return { context, replied: { ok: true, returned, said } };
  }
  const why = UNANSWERED[kind ?? -1];
  if (why === undefined || args.length !== 2) throw not();
  return { context, replied: { ok: false, why } };
}
