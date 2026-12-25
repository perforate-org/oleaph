/**
 * Answers each call with what `fetch` responds, through jco-std's
 * `wasi:http` adapter.
 */

import { fire, incomingHandler as adapted } from "@bytecodealliance/jco-std/wasi/0.2.6/http/adapters/hono/server";

import { begin } from "./build.ts";

type Handler = typeof adapted;

/** The export a node gives each request of the app's. */
export const incomingHandler: Handler = {
  handle(request, response) {
    begin();
    return adapted.handle(request, response);
  },
};

/** What answers a call: a Hono app's `fetch`, or a Node server's. */
export type Fetch = (request: Request) => Response | Promise<Response>;

/**
 * `response` with its body read whole, in one chunk. The adapter sets the
 * response once it wrote all of the body, and the host reads none before
 * that, so a second chunk would wait forever on room the first one took. A
 * body that fails as it is read fails the call, with nothing answered yet.
 *
 * One with no body (a 204, a 304, a redirect, an answer to `HEAD`) gets an
 * empty one, as the adapter fails on one that is missing, and loses its
 * `content-length`: that of an answer to `HEAD` is the length `GET` would
 * have, and the host fails a call whose body is not as long as it says.
 */
async function whole(response: Response): Promise<Response> {
  const headers = new Headers(response.headers);
  if (response.body === null) headers.delete("content-length");
  const bytes = new Uint8Array(await response.arrayBuffer());
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(bytes);
      controller.close();
    },
  });
  return { status: response.status, headers, body } as Response;
}

/** Answers each call with what `fetch` responds. */
export function answer(fetch: Fetch): void {
  const app = { fetch: async (request: Request) => whole(await fetch(request)) };
  fire(app as Parameters<typeof fire>[0]);
}
