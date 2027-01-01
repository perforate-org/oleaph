/**
 * GQL and SQL over the space's graph, asked of the engine the app carries:
 * `oleaph-js build` puts it into an app that imports this.
 */

import { query as cachedHost } from "oleaph:db/cached@0.1.0";
import { type Code, type Eyes, type Failure, query as queryHost } from "oleaph:db/gql@0.1.0";

import type { QueryParameter, QueryResult } from "@oleaph/data";
import { type Ask, asks, Reader } from "@oleaph/data/wire";
import { hosted } from "./build.ts";

// Pure, for an app that never asks not to carry the engine.
const host = /* @__PURE__ */ hosted({ query: queryHost });
const kept = /* @__PURE__ */ hosted({ query: cachedHost });

/**
 * What left the graph's answer undone: `code` says how, by the names that the
 * errors of `@oleaph/client` have, and `message` why.
 */
export class GraphError extends Error {
  readonly code: Code;

  constructor(code: Code, message: string) {
    super(message);
    this.name = "GraphError";
    this.code = code;
  }
}

function isFailure(payload: unknown): payload is Failure {
  return typeof payload === "object" && payload !== null && "code" in payload && "message" in payload;
}

/** What `query` answers to an ask, its failure thrown as a `GraphError`. */
function told<T>({ frame, read }: Ask<T>, query: (frame: Uint8Array) => Uint8Array): T {
  let answer: Uint8Array;
  try {
    answer = query(frame);
  } catch (error) {
    const payload = typeof error === "object" && error !== null && "payload" in error ? error.payload : error;
    if (isFailure(payload)) {
      throw new GraphError(payload.code, payload.message);
    }
    throw error;
  }
  return read(new Reader(answer));
}

/** What the space's graph answers to an ask, as `eyes` see it, its failure thrown as a `GraphError`. */
export function answered<T>(ask: Ask<T>, eyes: Eyes = "app"): T {
  return told(ask, (frame) => host.query(frame, eyes));
}

/**
 * What the space's graph answers `query`, in GQL (ISO/IEC 39075), whose
 * parameters `$name` are the values of `parameters`:
 *
 * ```ts
 * const query = "MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name";
 * const { rows } = db.gql(query, { age: 30 }); // [{ name: "Alice" }, ...]
 * ```
 *
 * In an update the query may change the graph too: later queries see that, and
 * it applies with the call's other writes. The space grants the app its
 * graph (`read-graph`, `write-graph`). Give what comes from outside as a
 * parameter, never as a part of `query`. A query that has no answer throws
 * `GraphError`, and leaves the graph as it was.
 */
export function gql(query: string, parameters: Readonly<Record<string, QueryParameter>> = {}): QueryResult {
  return answered(asks.gql(query, parameters));
}

/**
 * The same in SQL, whose parameters `$1`, `$2`, … are `parameters` in order:
 *
 * ```ts
 * const { rows } = db.sql("SELECT name FROM person WHERE age > $1", [30]);
 * ```
 *
 * Each label is a table: one of nodes has their properties as its columns, and
 * one of edges has `id`, `src` and `dst` too. It answers, changes the graph and
 * fails as `db.gql` does.
 */
export function sql(query: string, parameters: readonly QueryParameter[] = []): QueryResult {
  return answered(asks.sql(query, parameters));
}

/**
 * Queries of the graph as whoever made the call may see it, by what `GRANT`
 * gave them: `db.gql` and `db.sql` see all that the space grants the app.
 *
 * ```ts
 * const { rows } = db.forCaller.gql("MATCH (p:Post) RETURN p.title AS title");
 * ```
 *
 * They are answered as if there were nothing else: what is hidden is in no
 * count and on no path, and its names are as names that nobody wrote. One who
 * proved nothing sees what is granted to `PUBLIC`. In an update they change what
 * the caller was granted to, and throw a `GraphError` of the code `rejected`
 * where they may not. Where the space never granted anything, all of the
 * graph is seen, and none of it changed.
 */
export const forCaller = {
  gql(query: string, parameters: Readonly<Record<string, QueryParameter>> = {}): QueryResult {
    return answered(asks.gql(query, parameters), "caller");
  },
  sql(query: string, parameters: readonly QueryParameter[] = []): QueryResult {
    return answered(asks.sql(query, parameters), "caller");
  },
} as const;

/**
 * Queries whose answers the node keeps in memory, until something that they were
 * made from changes. The same query with the same parameters is then answered
 * without a look at the graph:
 *
 * ```ts
 * const { rows } = db.cached.gql("MATCH (p:Person) RETURN p.city AS city, COUNT(*) AS people");
 * ```
 *
 * An answer is never older than that of `db.gql`: it is dropped with the
 * change. It pays off where a query looks at much more than it answers, and
 * is asked more often than that changes.
 *
 * Answers are kept for calls that only read, and those that depend on the time or
 * on chance are not. A query that would change the graph throws a `GraphError`
 * of the code `rejected`.
 */
export const cached = {
  gql(query: string, parameters: Readonly<Record<string, QueryParameter>> = {}): QueryResult {
    return told(asks.gql(query, parameters), (frame) => kept.query(frame));
  },
  sql(query: string, parameters: readonly QueryParameter[] = []): QueryResult {
    return told(asks.sql(query, parameters), (frame) => kept.query(frame));
  },
} as const;
