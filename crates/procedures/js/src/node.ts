/**
 * A Node HTTP app (Express, Connect, Koa's `app.callback()`, a bare
 * `(req, res)` handler) as an Oleaph app's HTTP handler.
 *
 * ```js
 * import express from "express";
 * import { warm } from "@oleaph/app/node";
 * const app = express();
 * app.get("/", (req, res) => res.send("hello"));
 * app.listen(3000);
 * warm(["/"]);
 * export { incomingHandler } from "@oleaph/app/node";
 * ```
 *
 * `oleaph-js build` bundles `node:http` and the other builtins as Oleaph
 * has them: `listen` opens no socket but names the handler each call is
 * given to, as an `IncomingMessage` and a `ServerResponse`.
 */

import http from "node:http";
import { fire } from "@bytecodealliance/jco-std/wasi/0.2.6/http/adapters/hono/server";

export { incomingHandler } from "@bytecodealliance/jco-std/wasi/0.2.6/http/adapters/hono/server";

/** A Node handler: what `http.createServer` takes. */
export type Handler = (req: http.IncomingMessage, res: http.ServerResponse) => void;

type Serving = (request: Request) => Promise<Response>;

/** What the bundled `node:http` adds to Node's: how a call is answered. */
const bundled = http as unknown as Record<symbol, unknown>;
const served = bundled[Symbol.for("oleaph.served")] as Serving;

/** Paths no app routes: asking one runs the router and a response. */
const UNROUTED = "/.oleaph/warming";

/**
 * Asks the app for each of `paths`, and a path no app routes, while it is
 * built, so the code they run is compiled once there and not again in each
 * call: a call starts from what building left. Call it after `listen`, and
 * warm only routes that read nothing and write nothing, as no key is there
 * to read while the app is built.
 */
export function warm(paths: string[] = []): void {
  for (const path of [UNROUTED, ...paths]) {
    served(new Request(new URL(path, "http://localhost/"))).catch(() => undefined);
  }
}

/**
 * Serves `handler` without a server: what `http.createServer(handler)
 * .listen()` does, and warms as `warm` does.
 */
export function serve(handler: Handler, paths: string[] = []): void {
  http.createServer(handler).listen();
  warm(paths);
}

fire({ fetch: served } as Parameters<typeof fire>[0]);
