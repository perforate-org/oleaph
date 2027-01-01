/**
 * Pages a node keeps and serves again, until what they show changes.
 *
 * ```js
 * import { cachedPage } from "@oleaph/app/cache";
 * app.get("/items/:id", (c) => c.html(page(db.get(items, c.req.param("id"))), 200, cachedPage()));
 * ```
 *
 * The node has all that the call read watched, and serves the page again only
 * while none of it changed. An app can name what a page shows by tags instead, as
 * with Next.js and Astro, so that not every change has it drawn again:
 *
 * ```js
 * import { cachedPage, invalidate } from "@oleaph/app/cache";
 * app.get("/items/:id", (c) => {
 *   const id = c.req.param("id");
 *   return c.html(page(db.get(items, id)), 200, cachedPage({ tags: [`item:${id}`] }));
 * });
 * app.post("/items/:id", async (c) => {
 *   const id = c.req.param("id");
 *   db.put(items, id, await c.req.json());
 *   invalidate([`item:${id}`]);
 *   return c.text("changed");
 * });
 * ```
 *
 * A tag is a number among the app's keys, which `invalidate` adds to, so the
 * number changes in the same commit as the data. A page carries the
 * numbers as they were in the call that drew it, and the node serves it
 * again only while they still are.
 */

import { defineMap, t } from "@oleaph/data";
import * as db from "./db.ts";

/** How long a page may be served again. */
export type Caching = {
  /**
   * `"changed"`: until anything changes that was read to draw the page. The time
   * and chance are not among that: give `maxAge` too if it shows them.
   */
  readonly until?: "changed";
  /** What the page shows: `invalidate` of any has the page drawn again. */
  readonly tags?: Iterable<string>;
  /** The seconds for which the page is fresh: as long as `until` and its tags let it, unless given. */
  readonly maxAge?: number;
  /** The seconds after `maxAge` for which the page is still served, as another is drawn. */
  readonly swr?: number;
};

/** A number for each tag, which grows whenever what it stands for is changed. */
const numbers = defineMap("oleaph.tags", t.text, t.i64);

/**
 * The most that `invalidate` adds to a tag's number, by chance. Nodes keep
 * pages on disk, and a space can go back to what it was, as when all its
 * members crash and it need not outlast that. If one were added each time,
 * the number would then come to what a page drawn before the crash carries,
 * though something else was changed.
 */
const MOST_STEP = 1 << 20;

/** `bytes` in base64url, unpadded. */
function base64url(bytes: Uint8Array): string {
  const text = btoa(String.fromCharCode(...bytes));
  return text.replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

/** The key of `tag`, and the number it holds, as a node checks them. */
function held(tag: string): string {
  const key = base64url(numbers.key(tag));
  const number = db.get(numbers, tag);
  return number === undefined ? key : `${key}=${base64url(numbers.value.toBytes(number))}`;
}

/**
 * The headers by which a node keeps a response and serves it again to all
 * who ask for the same address: until anything it read changes, if nothing is
 * given; none, if `caching` names no `until`, tags or age. Get them in the call that
 * reads what the page shows.
 *
 * A node keeps what a `GET` with no cookies and no other header of the
 * visitor's draws, so that no visitor's page is served to another. It keeps
 * no response that sets a cookie or has more than 128 tags.
 */
export function cachedPage(caching: Caching = { until: "changed" }): Record<string, string> {
  const { until, tags = [], maxAge, swr } = caching;
  const headers: Record<string, string> = {};
  // Whatever the tags stand for is among what is read.
  const holding = until === "changed" ? ["*"] : [...new Set(tags)].map(held);
  if (holding.length > 0) {
    headers["oleaph-kept-while"] = holding.join(", ");
  }
  if (maxAge !== undefined) {
    const stale = swr === undefined ? "" : `, stale-while-revalidate=${swr}`;
    headers["cdn-cache-control"] = `max-age=${maxAge}${stale}`;
  }
  return headers;
}

/**
 * Has every page that shows any of `tags` drawn again the next time it is
 * asked for, once the call applies. It is a write: call it from an update,
 * with the writes that change what the tags stand for.
 */
export function invalidate(tags: Iterable<string>): void {
  for (const tag of new Set(tags)) {
    db.add(numbers, tag, BigInt(1 + Math.floor(Math.random() * MOST_STEP)));
  }
}
