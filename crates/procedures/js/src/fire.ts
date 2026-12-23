/**
 * Answers each call with what `fetch` responds, through jco-std's
 * `wasi:http` adapter.
 */

import { fire } from "@bytecodealliance/jco-std/wasi/0.2.6/http/adapters/hono/server";

export { incomingHandler } from "@bytecodealliance/jco-std/wasi/0.2.6/http/adapters/hono/server";

/** What answers a call: a Hono app's `fetch`, or a Node server's. */
export type Fetch = (request: Request) => Response | Promise<Response>;

/**
 * A response with a body: one with none (a 204, a 304, a redirect) as
 * empty, as the adapter writes only a body it can read and fails the call
 * on one that is missing. It loses its `content-length`: that of an answer
 * to `HEAD` is the length `GET` would have, and the host fails a call whose
 * body is not as long as it says.
 */
function bodied(response: Response): Response {
  if (response.body !== null) return response;
  const empty = new ReadableStream<Uint8Array>({ start: (controller) => controller.close() });
  const headers = new Headers(response.headers);
  headers.delete("content-length");
  return { status: response.status, headers, body: empty } as Response;
}

/** Answers each call with what `fetch` responds. */
export function answer(fetch: Fetch): void {
  const app = { fetch: async (request: Request) => bodied(await fetch(request)) };
  fire(app as Parameters<typeof fire>[0]);
}
