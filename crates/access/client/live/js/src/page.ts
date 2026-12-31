/** What a page follows of the server that it came from. */

import type { Asked } from "./asked.ts";
import { Connection } from "./connection.ts";
import type { Followed } from "./followed.ts";

let connection: Connection | undefined;

/** The page's connection, which is opened for the first that follows. */
function own(): Connection {
  connection ??= new Connection();
  return connection;
}

/** The answer to a `GET` of `path`, or to another request that only reads: see [`Connection.live`]. */
export function live<T = unknown>(asked: string | Asked): Followed<T> {
  return own().live(asked);
}

/** As [`Connection.gql`]. */
export function gql<T = unknown>(
  space: string,
  text: string,
  parameters?: Readonly<Record<string, unknown>>,
): Followed<T> {
  return own().gql(space, text, parameters);
}

/** As [`Connection.sql`]. */
export function sql<T = unknown>(space: string, text: string, parameters?: readonly unknown[]): Followed<T> {
  return own().sql(space, text, parameters);
}
