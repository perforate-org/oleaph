/**
 * How typed keys, values and maps lie as bytes, as `oleaph-data` lays them
 * out: what an app (`@oleaph/app`) and a client (`@oleaph/client`) share,
 * so that one declares a map and both read it.
 */

export * as fixed from "./fixed.ts";
export * as keys from "./key.ts";
export * as values from "./value.ts";
export type { Fixed, Kind } from "./fixed.ts";
export type { Key, KeyPart } from "./key.ts";
export type { Counter, Value } from "./value.ts";
export { Map, type Bound, type Bounds, type Range } from "./map.ts";
export { Malformed, type Why } from "./malformed.ts";
export { NodeId } from "./node.ts";
