/**
 * Oleaph DB's client for Node.
 *
 * {@link defineMap} names a part of a space and the types of its keys and
 * values, made of {@link t}; {@link Space} reads and writes maps, each
 * operation in as few round trips as it allows. Keys and values lie as `oleaph-data` lays them out,
 * so what a Rust client or an app wrote reads the same here.
 *
 * `Space.graph` is the space's {@link Graph}: nodes, and edges
 * between them. {@link Space.gql} asks it queries.
 */

export {
  Decimal,
  DecodeError,
  defineMap,
  Float,
  Json,
  NodeId,
  QueryResult,
  t,
  Temporal,
  TypedMap,
  Uuid,
  wholeMap,
  ZonedTime,
} from "@oleaph/data";
export type {
  Bounds,
  ColumnType,
  Comparison,
  Conditions,
  DataType,
  Direction,
  Edge,
  EdgeOptions,
  JsonValue,
  KeyPartType,
  KeyType,
  NewEdgeOptions,
  NewNode,
  Node,
  Path,
  QueryParameter,
  QueryValue,
  RangeOptions,
  Row,
  Selection,
  Shape,
  StandardSchema,
  SubGraphOptions,
  TemporalValue,
  ValueType,
} from "@oleaph/data";
export { Batch, type PutOptions, type SumLimits } from "./batch.ts";
export { type CachedSpace } from "./cached.ts";
export {
  Cluster,
  connect,
  type ConnectOptions,
  DELETE,
  type Deletion,
  type GeneratedKey,
  generateKey,
  type KeyOptions,
  type Kept,
  principalOf,
  publicKey,
  Space,
} from "./client.ts";
export { OleaphError, type ErrorCode } from "./error.ts";
export { Graph, type GraphChanges, type GraphReads, Snapshot, type SpaceView, SubGraph } from "./graph.ts";
export { type Live, type LiveSpace, type LiveView } from "./live.ts";
export { type RowStream, type StreamView } from "./stream.ts";
export { type CallOptions } from "./options.ts";
export { type Transaction } from "./transaction.ts";
