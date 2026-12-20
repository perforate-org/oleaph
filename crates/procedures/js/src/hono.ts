/**
 * A Hono app as an Oleaph app's HTTP handler.
 *
 * ```js
 * import { Hono } from "hono";
 * import { serve } from "@oleaph/app/hono";
 * const app = new Hono();
 * app.get("/", (c) => c.text("hello"));
 * serve(app);
 * export { incomingHandler } from "@oleaph/app/hono";
 * ```
 */

import { fire } from "@bytecodealliance/jco-std/wasi/0.2.6/http/adapters/hono/server";

export { incomingHandler } from "@bytecodealliance/jco-std/wasi/0.2.6/http/adapters/hono/server";

/** What a Hono app gives `serve`: its `fetch`. */
type Fetching = { fetch(request: Request): Response | Promise<Response> };

/** Paths no app routes: asking one runs the router and a response. */
const UNROUTED = "/.oleaph/warming";

/**
 * Serves `app`. While the app is built, it first asks `app` for `warm`
 * and a path no app routes, so the code they run is compiled once there
 * and not again in each call: a call starts from what building left.
 * Warm only routes that read nothing and write nothing, as no key is
 * there to read while the app is built.
 */
export function serve(app: Fetching, warm: string[] = []): void {
  for (const path of [UNROUTED, ...warm]) {
    try {
      void Promise.resolve(app.fetch(new Request(new URL(path, "http://localhost/")))).catch(
        () => undefined,
      );
    } catch {
      // A route that fails while warming fails no call.
    }
  }
  fire(app as Parameters<typeof fire>[0]);
}
