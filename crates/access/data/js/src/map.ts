/**
 * Typed maps: the keys under one prefix of the app's area, with the layout
 * of `oleaph-data`'s `Map`.
 */

import { DecodeError } from "./decode-error.ts";
import { Reader, Writer } from "./frame.ts";
import { type KeyLayout, type KeyStart, putEscaped, text } from "./key.ts";
import { PLOT } from "./path.ts";
import type { KeyType, ValueType } from "./type.ts";
import type { ValueLayout } from "./value.ts";

/** The last byte there is: no bytes that start with it come after others. */
const LAST = 0xff;

/**
 * The keys of a map a range covers: those from `gte`, or after `gt`, and to
 * `lte`, or before `lt`; or else those that start with `prefix`, as text
 * does, or as a tuple does with its first parts. With none it covers all.
 */
export type Bounds<K> =
  | { readonly gte?: K; readonly gt?: K; readonly lte?: K; readonly lt?: K; readonly prefix?: never }
  | {
      readonly prefix: KeyStart<K>;
      readonly gte?: never;
      readonly gt?: never;
      readonly lte?: never;
      readonly lt?: never;
    };

/**
 * Which entries of a map a range reads: those within the {@link Bounds}, in key
 * order, or against it when `reverse` is true; the first `limit` of them in
 * that order, or all.
 */
export type RangeOptions<K> = Bounds<K> & {
  readonly limit?: number;
  readonly reverse?: boolean;
};

/** The limit `options` give, once it is checked to be one. */
export function readLimit({ limit }: { readonly limit?: number }): number | undefined {
  if (limit !== undefined && !(Number.isSafeInteger(limit) && limit >= 0)) {
    throw new RangeError(`the limit is ${limit}, not a whole number`);
  }
  return limit;
}

/** The keys a range covers, as bytes: `end` absent past the last key. */
export type Span = { start: Uint8Array; end: Uint8Array | undefined };

const utf8 = new TextEncoder();

/** Where each key is laid out: a writer of its own takes longer than the key. */
const LAID = new Writer();

function compare(left: Uint8Array, right: Uint8Array): number {
  const shorter = Math.min(left.length, right.length);
  for (let at = 0; at < shorter; at += 1) {
    const difference = (left[at] as number) - (right[at] as number);
    if (difference !== 0) return difference;
  }
  return left.length - right.length;
}

/** Where the bytes that start with `start` end, if anything comes after. */
function past(start: Uint8Array): Uint8Array | undefined {
  const last = start.findLastIndex((byte) => byte !== LAST);
  if (last < 0) {
    return undefined;
  }
  const end = start.slice(0, last + 1);
  end[last] = (end[last] as number) + 1;
  return end;
}

/**
 * Keys of type `K`, each holding a value of type `V`: what
 * {@link defineMap} defines. It holds no data itself; it says where a
 * space keeps them.
 */
export class TypedMap<K, V> {
  readonly #prefix: Uint8Array;
  readonly #name: Uint8Array;
  readonly #key: KeyLayout<K>;
  #label: string | undefined;
  /** How its values lie as bytes. */
  readonly value: ValueLayout<V>;

  constructor(prefix: Uint8Array, key: KeyLayout<K>, value: ValueLayout<V>, name = prefix) {
    this.#prefix = prefix;
    this.#name = name;
    this.#key = key;
    this.value = value;
  }

  /** This map within the plot `plot`, whose keys always share a shard. */
  inPlot<P>(type: KeyType<P>, plot: P): TypedMap<K, V> {
    const key = new Writer();
    type.key.encode(plot, key);
    const prefix = new Writer().byte(PLOT);
    putEscaped(key.frame, prefix);
    return new TypedMap(prefix.raw(this.#prefix).frame.slice(), this.#key, this.value, this.#name);
  }

  /** The prefix of its keys. */
  get prefix(): Uint8Array {
    return this.#prefix.slice();
  }

  /**
   * What tells the map from others: the prefix of its keys outside of every plot,
   * and the same for each key that a scope is split by.
   */
  get name(): Uint8Array {
    return this.#name.slice();
  }

  /** @internal The name it was defined by, or `undefined` for the map of every key. */
  get label(): string | undefined {
    this.#label ??= this.#name.length === 0 ? undefined : text.decode(this.#name);
    return this.#label;
  }

  /** @internal The map of the same name that lies in no plot, and in a scope that nothing splits. */
  get unsplit(): TypedMap<K, V> {
    return new TypedMap(this.#name, this.#key, this.value);
  }

  /** The bytes of `key` in this map. */
  key(key: K): Uint8Array {
    const bytes = LAID.clear().raw(this.#prefix);
    this.#key.encode(key, bytes);
    return bytes.frame.slice();
  }

  /** The key `bytes` hold, if they lie in this map. */
  readKey(bytes: Uint8Array): K {
    if (compare(bytes.subarray(0, this.#prefix.length), this.#prefix) !== 0) {
      throw new DecodeError("the key is of another map");
    }
    return this.#key.decode(bytes.subarray(this.#prefix.length));
  }

  /**
   * @internal Appends `key` and the bytes `value` to `out`, as a host packs
   * entries: each after its length.
   */
  putEntry(key: K, value: Uint8Array, out: Writer): void {
    this.putKey(key, out);
    out.bytes(value);
  }

  /** @internal Appends the bytes of `key` in this map to `out`, after their length. */
  putKey(key: K, out: Writer): void {
    out.sized(() => {
      out.raw(this.#prefix);
      this.#key.encode(key, out);
    });
  }

  /**
   * @internal The entries that a host packed, which lists those of a {@link span}
   * of this map, whose values lie there as `value` says.
   */
  readEntries(packed: Uint8Array, value: ValueLayout<V>): Array<[K, V]> {
    const [reader, start] = [new Reader(packed), this.#prefix.length];
    const entries: Array<[K, V]> = [];
    while (reader.more) {
      const key = this.#key.decode(reader.bytes().subarray(start));
      entries.push([key, value.fromBytes(reader.bytes())]);
    }
    return entries;
  }

  /** The keys `bounds` cover, or `undefined` when they cover none. */
  span(bounds: Bounds<K> = {}): Span | undefined {
    const { gte, gt, lte, lt, prefix } = bounds;
    for (const [one, other] of [["gte", "gt"], ["lte", "lt"]] as const) {
      if (bounds[one] !== undefined && bounds[other] !== undefined) {
        throw new TypeError(`both ${one} and ${other} are given`);
      }
    }
    if (prefix !== undefined) {
      if ([gte, gt, lte, lt].some((bound) => bound !== undefined)) {
        throw new TypeError("a prefix is given with another bound");
      }
      const bytes = new Writer().raw(this.#prefix);
      this.#key.encodeStart(prefix, bytes);
      const start = bytes.frame.slice();
      return { start, end: past(start) };
    }
    const start =
      gt !== undefined ? this.#after(gt) : gte !== undefined ? this.key(gte) : this.prefix;
    const end =
      lte !== undefined
        ? this.#after(lte)
        : lt !== undefined
          ? this.key(lt)
          : past(this.#prefix);
    return end !== undefined && compare(end, start) <= 0 ? undefined : { start, end };
  }

  #after(key: K): Uint8Array {
    return new Writer().raw(this.key(key)).byte(0).frame.slice();
  }
}

/**
 * The map named `name`, of keys and values of the types given:
 *
 * ```ts
 * const scores = defineMap("scores", t.tuple(t.text, t.u32), t.i64);
 * ```
 *
 * Every program that defines it alike reads and writes the same data.
 */
export function defineMap<K, V>(name: string, key: KeyType<K>, value: ValueType<V>): TypedMap<K, V> {
  const prefix = new Writer();
  putEscaped(utf8.encode(name), prefix);
  return new TypedMap(prefix.frame.slice(), key.key, value.value);
}

/** The map of every key there is, those of the named maps included. */
export function wholeMap<K, V>(key: KeyType<K>, value: ValueType<V>): TypedMap<K, V> {
  return new TypedMap(new Uint8Array(), key.key, value.value);
}
