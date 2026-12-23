/**
 * OleaphDB's client for Node.
 *
 * A `Map` names a part of a namespace and the types of its keys and values;
 * {@link Namespace} reads and writes maps, each operation in as few round
 * trips as it allows. Keys and values lie as `oleaph-data` lays them out,
 * so what a Rust client or an app wrote reads the same here.
 *
 * `Namespace.graph` is the namespace's {@link Graph}: nodes, and labeled
 * edges between them.
 */

export { fixed, keys, values, Malformed, Map, NodeId } from "@oleaph/data";
export type { Bound, Bounds, Counter, Fixed, Key, KeyPart, Value, Why } from "@oleaph/data";
export { Batch, Guarded, type Within } from "./batch.ts";
export { Change } from "./change.ts";
export { clientKey, Cluster, connect, Namespace, type Entry } from "./client.ts";
export { OleaphError, type Code } from "./error.ts";
export { Graph, Snapshot } from "./graph.ts";
export { EdgeLabel, NodeLabel, Property, type Step } from "./graph/label.ts";
export type { Direction } from "./graph/wire.ts";
