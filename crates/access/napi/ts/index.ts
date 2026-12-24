/**
 * OleaphDB's client for Node.
 *
 * {@link defineMap} names a part of a namespace and the types of its keys and
 * values, made of {@link t}; {@link Namespace} reads and writes maps, each
 * operation in as few round trips as it allows. Keys and values lie as `oleaph-data` lays them out,
 * so what a Rust client or an app wrote reads the same here.
 *
 * `Namespace.graph` is the namespace's {@link Graph}: nodes, and labeled
 * edges between them. {@link Namespace.gql} asks it queries.
 */

export { DecodeError, defineMap, fixed, NodeId, t, TypedMap, wholeMap } from "@oleaph/data";
export type { Bounds, DataType, Fixed, KeyPartType, KeyType, ValueType } from "@oleaph/data";
export { Batch, type SumLimits } from "./batch.ts";
export { clientKey, Cluster, connect, Namespace, type ConnectOptions } from "./client.ts";
export { OleaphError, type ErrorCode } from "./error.ts";
export { Graph, Snapshot } from "./graph.ts";
export { EdgeLabel, NodeLabel, Property, type Step } from "./graph/label.ts";
export type { Direction } from "./graph/wire.ts";
export { Answer } from "./query.ts";
export { Chrono, type ChronoParts } from "./query/chrono.ts";
export { Decimal } from "./query/decimal.ts";
export * as types from "./query/types.ts";
export type { Edge, Node, Path, Row, Shape, Type } from "./query/types.ts";
export type { Parameter, Queried } from "./query/value.ts";
