/** Writes to maps, gathered to apply as one. */

import { IntegerLayout, type TypedMap, whole } from "@oleaph/data";
import { Reader, Writer } from "@oleaph/data/wire";

/** The writes a frame can hold, by the tag `Act` in `driver/src/frame.rs` reads. */
const Act = { put: 0, delete: 1, insert: 2, add: 3 } as const;

/** What says how long a value put stays, by the tag `Stays` there reads. */
const Stays = { lasting: 0, expiring: 1, asBefore: 2 } as const;

/** The least and the most a sum may be: the least and the most a counter holds. */
const MIN = -(1n << 63n);
const MAX = (1n << 63n) - 1n;

/** How a value is put. */
export type PutOptions = {
  /**
   * How long the value lives, in milliseconds from the moment it is written, by
   * the clock of the database. Then its key holds nothing, and the database frees
   * the space. Without it, the value lasts.
   */
  readonly expiresIn?: number | undefined;
};

/** What `Space.getWithExpiry` answers: a value, and how much longer it is there. */
export type Expiring<V> = {
  readonly value: V;
  /** In milliseconds, as `expiresIn` of {@link PutOptions}; `undefined` if the value lasts. */
  readonly expiresIn: number | undefined;
};

/** The value that `held` is of `map`, after how much longer it is there. */
export function expiring<K, V>(map: TypedMap<K, V>, held: Uint8Array): Expiring<V> {
  const read = new Reader(held);
  const expiresIn = read.byte() === Stays.lasting ? undefined : Number(read.long());
  return { value: map.value.fromBytes(read.rest()), expiresIn };
}

/** Where a sum may lie, both ends included. */
export type SumLimits<N> = {
  /** The least it may be: a balance spent only if it is enough has `min: 0n`. */
  readonly min?: N;
  readonly max?: N;
};

/**
 * Writes applied all or none by `Space.write`, in the order they are
 * gathered:
 *
 * ```ts
 * await db.write(new Batch().put(names, 1, "Alice").delete(names, 2));
 * ```
 *
 * `put` and `delete` alone may write anywhere. With an `insert` or an `add`,
 * which has a condition, every key of the batch must lie on one shard, as the
 * keys of one plot (`TypedMap.inPlot`) do: it fails as `"cross-shard"`
 * otherwise.
 */
export class Batch {
  readonly #acts = new Writer();
  #size = 0;

  /** Lays out a write of `kind` to `key`: what follows it is the caller's. */
  #act(kind: keyof typeof Act, key: Uint8Array): Writer {
    this.#size += 1;
    return this.#acts.byte(Act[kind]).bytes(key);
  }

  /** Lays out a write of `value` to `key` of `map`, to stay for `expiresIn`. */
  #put<K, V>(
    kind: "put" | "insert",
    map: TypedMap<K, V>,
    [key, value]: readonly [K, V],
    { expiresIn }: PutOptions,
  ): this {
    const bytes = map.value.toBytes(value);
    const lives = expiresIn === undefined ? undefined : milliseconds(expiresIn);
    const acts = this.#act(kind, map.key(key)).bytes(bytes);
    if (lives === undefined) {
      acts.byte(Stays.lasting);
    } else {
      acts.byte(Stays.expiring).signed(lives);
    }
    return this;
  }

  /** Sets `key` of `map` to `value`, whatever it holds. */
  put<K, V>(map: TypedMap<K, V>, key: K, value: V, options: PutOptions = {}): this {
    return this.#put("put", map, [key, value], options);
  }

  /** Sets `key` of `map` to `value`, or fails as `"already-exists"` if it holds one. */
  insert<K, V>(map: TypedMap<K, V>, key: K, value: V, options: PutOptions = {}): this {
    return this.#put("insert", map, [key, value], options);
  }

  /**
   * Sets `key` of `map` to `value`, which lives as long as the value it replaces
   * would have.
   *
   * @internal
   */
  replace<K, V>(map: TypedMap<K, V>, key: K, value: V): this {
    const bytes = map.value.toBytes(value);
    this.#act("put", map.key(key)).bytes(bytes).byte(Stays.asBefore);
    return this;
  }

  /**
   * Adds `by` to the integer that `key` of `map` holds, or to zero if it holds
   * none. It fails as `"out-of-range"` when the sum would leave `limits`, or
   * what the type of the map's values holds. The sum lives as long as the integer
   * would have.
   */
  add<K, N extends number | bigint>(
    map: TypedMap<K, N>,
    key: K,
    by: N,
    limits: SumLimits<N> = {},
  ): this {
    const { value } = map;
    if (!(value instanceof IntegerLayout)) {
      throw new TypeError("the map's values are no integers");
    }
    const min = within(limits.min ?? value.min);
    const max = within(limits.max ?? value.max);
    if (min > max) {
      throw new RangeError(`nothing lies from ${min} to ${max}`);
    }
    const added = whole(by);
    if (within(added) !== added) {
      throw new RangeError(`${added} does not fit in 64 bits`);
    }
    this.#act("add", map.key(key)).signed(added).signed(min).signed(max);
    return this;
  }

  /** Deletes `key` of `map`, if it holds anything. */
  delete<K, V>(map: TypedMap<K, V>, key: K): this {
    this.#act("delete", map.key(key));
    return this;
  }

  /** How many writes it holds. */
  get size(): number {
    return this.#size;
  }

  /**
   * Its writes as the native side reads them.
   *
   * @internal
   */
  get frame(): Uint8Array {
    return this.#acts.frame;
  }
}

/** `length` in whole milliseconds, no shorter than it is. */
function milliseconds(length: number): bigint {
  if (!(length >= 0 && length <= Number.MAX_SAFE_INTEGER)) {
    throw new RangeError(`expiresIn is ${length}, not a number of milliseconds`);
  }
  return BigInt(Math.ceil(length));
}

/** The integer nearest to `value` that a sum may be. */
function within(value: number | bigint): bigint {
  const wide = whole(value);
  if (wide < MIN) return MIN;
  return wide > MAX ? MAX : wide;
}
