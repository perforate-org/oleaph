/**
 * A typed map: the keys under one prefix of the app's space, with the
 * layout of `oleaph-data`'s `Map`.
 */

import { type Key, putEscaped } from "./key.ts";
import { Malformed } from "./malformed.ts";
import type { Value } from "./value.ts";

/** The byte that starts a plot: see `oleaph-data`'s `Map::in_plot`. */
const PLOT = 0xff;

/** What ends a named prefix, raised by one: the end of all its keys. */
const PAST_PREFIX = 0x02;

/** Where a range of keys starts or ends. */
export type Bound<K> = { key: K; inclusive: boolean };

/** A range of a map's keys: from `start`, before `end`. */
export type Bounds<K> = { from?: Bound<K>; to?: Bound<K> };

/** The keys a range covers, as bytes: `end` absent past the last key. */
export type Range = { start: Uint8Array; end: Uint8Array | undefined };

const utf8 = new TextEncoder();

function compare(left: Uint8Array, right: Uint8Array): number {
  const shorter = Math.min(left.length, right.length);
  for (let at = 0; at < shorter; at += 1) {
    const difference = (left[at] as number) - (right[at] as number);
    if (difference !== 0) return difference;
  }
  return left.length - right.length;
}

/** The keys of type `K` under a prefix, holding values of type `V`. */
export class Map<K, V> {
  readonly #prefix: Uint8Array;
  readonly #key: Key<K>;
  /** How its values lie as bytes. */
  readonly value: Value<V>;

  private constructor(prefix: Uint8Array, key: Key<K>, value: Value<V>) {
    this.#prefix = prefix;
    this.#key = key;
    this.value = value;
  }

  /** The map named `name`: its keys follow the escaped name. */
  static named<K, V>(name: string, key: Key<K>, value: Value<V>): Map<K, V> {
    const prefix: number[] = [];
    putEscaped(utf8.encode(name), prefix);
    return new Map(Uint8Array.from(prefix), key, value);
  }

  /** The map of every key, with no prefix. */
  static whole<K, V>(key: Key<K>, value: Value<V>): Map<K, V> {
    return new Map(new Uint8Array(), key, value);
  }

  /** This map within the plot `plot`, whose keys always share a shard. */
  inPlot<P>(kind: Key<P>, plot: P): Map<K, V> {
    const key: number[] = [];
    kind.encode(plot, key);
    const prefix: number[] = [PLOT];
    putEscaped(Uint8Array.from(key), prefix);
    prefix.push(...this.#prefix);
    return new Map(Uint8Array.from(prefix), this.#key, this.value);
  }

  /** The prefix of its keys. */
  get prefix(): Uint8Array {
    return this.#prefix.slice();
  }

  /** The bytes of `key` in this map. */
  key(key: K): Uint8Array {
    const bytes = [...this.#prefix];
    this.#key.encode(key, bytes);
    return Uint8Array.from(bytes);
  }

  /** The key `bytes` hold, if they lie in this map. */
  readKey(bytes: Uint8Array): K {
    if (compare(bytes.subarray(0, this.#prefix.length), this.#prefix) !== 0) {
      throw new Malformed("outside");
    }
    return this.#key.decode(bytes.subarray(this.#prefix.length));
  }

  /** The keys `bounds` cover, or `undefined` when they cover none. */
  range(bounds: Bounds<K> = {}): Range | undefined {
    const start = bounds.from === undefined
      ? this.#prefix.slice()
      : bounds.from.inclusive
        ? this.key(bounds.from.key)
        : this.#after(bounds.from.key);
    const end = bounds.to === undefined
      ? this.#past()
      : bounds.to.inclusive
        ? this.#after(bounds.to.key)
        : this.key(bounds.to.key);
    if (end !== undefined && compare(end, start) <= 0) {
      return undefined;
    }
    return { start, end };
  }

  #after(key: K): Uint8Array {
    return Uint8Array.from([...this.key(key), 0]);
  }

  #past(): Uint8Array | undefined {
    if (this.#prefix.length === 0) {
      return undefined;
    }
    const past = this.#prefix.slice();
    past[past.length - 1] = PAST_PREFIX;
    return past;
  }
}
