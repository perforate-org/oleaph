/** How often each may ask the app for something over HTTP. */

import type { Rate } from "./limit.ts";
import { Card } from "./cards.ts";

/** The card that says them: `oleaph-rates` says how. */
const LIMITS = "oleaph:limits";

/** How often, and whom a {@link limitRequests} counts for each by itself. */
export interface RequestRate extends Rate {
  /**
   * `"address"`: an address, or IPv6 network (`/64`), that requests come from.
   *
   * `"caller"`: whoever signed a request, or its address where nobody did.
   * Whoever wants to can make a new key for each request, so set a limit for
   * addresses too.
   */
  readonly each: "address" | "caller";
}

const limits: string[] = [];

/**
 * Lets each ask for `what` `times` at once, and as many in each `per`
 * milliseconds after that. Whoever asks more often is answered `429`, and the
 * app does not run for it.
 *
 * ```ts
 * limitRequests("/*", { each: "address", times: 600, per: 60_000 });
 * limitRequests("POST /login", { each: "address", times: 10, per: 60_000 });
 * ```
 *
 * `what` is a path of the app, after a method if only that counts. A part that
 * begins with `:` is any (`/posts/:id`), and a last one of `*` is all that
 * follow (`/api/*`). An app with a limit that makes no sense, or that is for
 * more than a day, is not installed.
 *
 * Each node counts by itself, in memory, what comes to it. So this keeps those
 * who hammer an app from costing it much. For what must hold to the last count,
 * there is `defineLimit`.
 */
export function limitRequests(what: string, { each, times, per }: RequestRate): void {
  limits.push(`${times} ${per} ${each} ${what}`);
}

/** The card that says the limits, if there are any. */
export function limitCards(): Card[] {
  return limits.length === 0 ? [] : [Card.update(LIMITS, limits.join("\n"))];
}
