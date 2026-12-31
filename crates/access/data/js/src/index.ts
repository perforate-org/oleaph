/**
 * What an app (`@oleaph/app`) and a client (`@oleaph/client`) share: maps and
 * how their typed keys and values lie as bytes, as `oleaph-data` lays them
 * out, so that one declares a map and both read it; and the values and the
 * results of queries.
 */

export * as t from "./query/column.ts";
export type { DataType, KeyPartType, KeyType, ValueType } from "./type.ts";
export { defineMap, TypedMap, readLimit, wholeMap, type Bounds, type RangeOptions, type Span } from "./map.ts";
export { mark, split } from "./format.ts";
export { DecodeError } from "./decode-error.ts";
export { whole } from "./integer.ts";
export { NodeId } from "./node.ts";
export type { StandardSchema } from "./schema.ts";
export { IntegerLayout, type ValueLayout } from "./value.ts";
export { Decimal } from "./query/decimal.ts";
export { Float } from "./query/float.ts";
export { Json, type JsonValue } from "./query/json.ts";
export { QueryResult } from "./query/result.ts";
export type { TemporalValue } from "./query/named.ts";
export { Temporal } from "temporal-polyfill";
export { Cidr, Inet } from "./query/network.ts";
export { Uuid } from "./query/uuid.ts";
export { ZonedTime } from "./query/zoned-time.ts";
export type { Direction, EdgeOptions, NewEdgeOptions, NewNode } from "./query/ask.ts";
export type { Comparison, Conditions, Selection, SubGraphOptions } from "./query/sub-graph.ts";
export type { ColumnType, Edge, Node, Path, Row, Shape } from "./query/column.ts";
export type { QueryParameter, QueryValue } from "./query/value.ts";
