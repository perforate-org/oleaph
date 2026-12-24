/**
 * GQL over the namespace's graph, asked of the engine the app carries:
 * `oleaph-js build` puts it into an app that imports this.
 */

import { query as ask } from "oleaph:db/gql@0.1.0";

import type { QueryParameter, QueryResult } from "@oleaph/data";
import { asks, Reader } from "@oleaph/data/wire";

/** Why a query has no answer, as its message says. */
export class QueryFailed extends Error {
  constructor(why: string) {
    super(why);
    this.name = "QueryFailed";
  }
}

/** The frame that answers the frame `asked`. */
function answered(asked: Uint8Array): Uint8Array {
  try {
    return ask(asked);
  } catch (error) {
    const why = typeof error === "object" && error !== null && "payload" in error ? error.payload : error;
    if (typeof why === "string") {
      throw new QueryFailed(why);
    }
    throw error;
  }
}

/**
 * What the namespace's graph answers `query`, in GQL (ISO/IEC 39075), whose
 * parameters `$name` are the values of `parameters`:
 *
 * ```ts
 * const query = "MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name";
 * const { rows } = db.gql(query, { age: 30 }); // [{ name: "Alice" }, ...]
 * ```
 *
 * In an update the query may change the graph too: later queries see that, and
 * it applies with the call's other writes. The namespace grants the app its
 * graph (`read-graph`, `write-graph`). Give what comes from outside as a
 * parameter, never as a part of `query`. A query that has no answer throws
 * `QueryFailed`, and leaves the graph as it was.
 */
export function gql(query: string, parameters: Readonly<Record<string, QueryParameter>> = {}): QueryResult {
  const { frame, read } = asks.gql(query, parameters);
  return read(new Reader(answered(frame)));
}
