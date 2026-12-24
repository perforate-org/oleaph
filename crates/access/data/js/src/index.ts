/**
 * How typed keys, values and maps lie as bytes, as `oleaph-data` lays them
 * out: what an app (`@oleaph/app`) and a client (`@oleaph/client`) share,
 * so that one declares a map and both read it.
 */

export * as fixed from "./fixed.ts";
export * as t from "./type.ts";
export type { Fixed, Kind } from "./fixed.ts";
export type { DataType, KeyPartType, KeyType, ValueType } from "./type.ts";
export { defineMap, TypedMap, readLimit, wholeMap, type Bounds, type RangeOptions, type Span } from "./map.ts";
export { DecodeError } from "./decode-error.ts";
export { whole } from "./integer.ts";
export { NodeId } from "./node.ts";
export { IntegerLayout } from "./value.ts";
