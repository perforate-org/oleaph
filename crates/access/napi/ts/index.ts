/**
 * OleaphDB's client for Node.
 *
 * A `Map` names a part of a namespace and the types of its keys and values;
 * {@link Namespace} reads and writes maps, each operation in as few round
 * trips as it allows. Keys and values lie as `oleaph-data` lays them out,
 * so what a Rust client or an app wrote reads the same here.
 */

export { keys, values, Malformed, Map } from "@oleaph/data";
export type { Bound, Bounds, Counter, Key, KeyPart, Value, Why } from "@oleaph/data";
export { Batch, Guarded, type Within } from "./batch.ts";
export { Change } from "./change.ts";
export { clientKey, Cluster, connect, Namespace, type Entry } from "./client.ts";
export { OleaphError, type Code } from "./error.ts";
