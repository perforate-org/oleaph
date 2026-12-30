/** How often each may ask the app for something over HTTP, or for how much fuel. */

import type { Rate } from "./limit.ts";
import { Card } from "./cards.ts";

/** The card that says them: `oleaph-rates` says how. */
const LIMITS = "oleaph:limits";

/** Whom a {@link limitRequests} counts for each by itself. */
interface Counted {
  /**
   * `"address"`: an address, or IPv6 network (`/64`), that requests come from.
   *
   * `"caller"`: whoever signed a request, or its address where nobody did.
   * Whoever wants to can make a new key for each request, so set a limit for
   * addresses too.
   */
  readonly each: "address" | "caller";
}

/** How often each may ask. */
export interface RequestRate extends Rate, Counted {
  readonly fuel?: never;
}

/** How much fuel the answers to each may burn. */
export interface FuelRate extends Counted {
  /**
   * So much, which comes back little by little, all of it in `per`. What an
   * answer burned is known once it is there, so each may ask while some is
   * left. The last ones may burn more, which is then waited for.
   */
  readonly fuel: number;
  /** In milliseconds. */
  readonly per: number;
  readonly times?: never;
}

const limits: string[] = [];

/**
 * Lets each ask for `what` `times` at once, and as many in each `per`
 * milliseconds after that; or while the answers burned less than `fuel`.
 * Whoever asks for more is answered `429`, and the app does not run for it.
 *
 * ```ts
 * limitRequests("/*", { each: "address", times: 600, per: 60_000 });
 * limitRequests("POST /login", { each: "address", times: 10, per: 60_000 });
 * limitRequests("/*", { each: "address", fuel: 20e9, per: 24 * 3_600_000 });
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
export function limitRequests(what: string, limit: RequestRate | FuelRate): void {
  const most = limit.fuel === undefined ? limit.times : `${limit.fuel}fuel`;
  limits.push(`${most} ${limit.per} ${limit.each} ${what}`);
}

/** The card that says the limits, if there are any. */
export function limitCards(): Card[] {
  return limits.length === 0 ? [] : [Card.update(LIMITS, limits.join("\n"))];
}
