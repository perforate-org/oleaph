/**
 * The types of what maps hold. Each says how it lies as a key, as a value or
 * as both: a map takes the ones that lie as it needs.
 */

import * as keys from "./key.ts";
import type { KeyLayout, PartLayout } from "./key.ts";
import type { NodeId } from "./node.ts";
import type { StandardSchema } from "./schema.ts";
import * as values from "./value.ts";
import type { ValueLayout } from "./value.ts";

/** A type the keys of a map may be of. */
export interface KeyType<T> {
  readonly key: KeyLayout<T>;
}

/** A type that parts of a tuple may be of, as well as keys. */
export interface KeyPartType<T> extends KeyType<T> {
  readonly key: PartLayout<T>;
}

/** A type the values of a map may be of. */
export interface ValueType<T> {
  readonly value: ValueLayout<T>;
}

/** A type both keys and values may be of. */
export interface DataType<T> extends KeyPartType<T>, ValueType<T> {}

/** Text. */
export const text: DataType<string> = { key: keys.text, value: values.text };

/** Bytes. */
export const bytes: DataType<Uint8Array> = { key: keys.bytes, value: values.bytes };

/**
 * Nothing: the value of a map whose keys are all it says. It takes no room,
 * and reads as `true` where the key is there.
 */
export const empty: DataType<true> = { key: keys.empty, value: values.empty };

/** `true` or `false`: as keys, `false` comes first. */
export const bool: DataType<boolean> = { key: keys.bool, value: values.bool };

/*
 * Integers, by how many bits they fit in, `i` for those with a sign: of up to
 * 32 bits as a `number`, wider as a `bigint`.
 */

export const u8: DataType<number> = { key: keys.u8, value: values.u8 };
export const u16: DataType<number> = { key: keys.u16, value: values.u16 };
export const u32: DataType<number> = { key: keys.u32, value: values.u32 };
export const u64: DataType<bigint> = { key: keys.u64, value: values.u64 };
export const u128: DataType<bigint> = { key: keys.u128, value: values.u128 };
export const i8: DataType<number> = { key: keys.i8, value: values.i8 };
export const i16: DataType<number> = { key: keys.i16, value: values.i16 };
export const i32: DataType<number> = { key: keys.i32, value: values.i32 };
export const i64: DataType<bigint> = { key: keys.i64, value: values.i64 };
export const i128: DataType<bigint> = { key: keys.i128, value: values.i128 };

/** A node of the space's graph, as a key: what a program keeps about it. */
export const nodeId: KeyPartType<NodeId> = { key: keys.nodeId };

/** Several values as one key, which sorts by the first, then the second, and on. */
export function tuple<T extends unknown[]>(
  ...parts: { [I in keyof T]: KeyPartType<T[I]> }
): KeyPartType<T> {
  const layouts = parts.map(({ key }) => key) as { [I in keyof T]: PartLayout<T[I]> };
  return { key: keys.tuple<T>(...layouts) };
}

/**
 * What JSON can say, as a value. `t.json(schema)` takes a schema of Zod,
 * Valibot, ArkType or the like: what it refuses is neither read nor written.
 * What it makes of the JSON is what is read, as a `Date` of a text. Without
 * one, as in `t.json<User>()`, what is read is taken to be a `T` as it is.
 */
export function json<T>(schema?: StandardSchema<T>): ValueType<T> {
  return { value: schema ? values.checkedJson(schema) : (values.json as ValueLayout<T>) };
}

/** Bytes as they lie, as a whole key and never part of a tuple. */
export const raw: KeyType<Uint8Array> = { key: keys.raw };
