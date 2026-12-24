/** Writes to maps, gathered to apply as one. */

import type { Counter, Map } from "@oleaph/data";

import { Writer } from "./frame.ts";

/** The writes a frame can hold, by the tag `Act` in `driver/src/frame.rs` reads. */
const Act = { put: 0, remove: 1, insert: 2, add: 3, addWithin: 4 } as const;

/** The least and the most a counter may come to hold. */
export type Within = { least: bigint; most: bigint };

/** Puts and removes, as both kinds of batch take them. */
abstract class Writes {
  readonly #acts = new Writer();
  #size = 0;

  /** Lays out a write of `kind` to `key`: what follows it is the caller's. */
  protected act(kind: keyof typeof Act, key: Uint8Array): Writer {
    this.#size += 1;
    return this.#acts.byte(Act[kind]).bytes(key);
  }

  /** Sets `key` of `map` to `value`, whatever it held. */
  put<K, V>(map: Map<K, V>, key: K, value: V): this {
    const bytes = map.value.toBytes(value);
    this.act("put", map.key(key)).bytes(bytes);
    return this;
  }

  /** Removes `key` of `map`. */
  remove<K, V>(map: Map<K, V>, key: K): this {
    this.act("remove", map.key(key));
    return this;
  }

  /** How many writes it holds. */
  get size(): number {
    return this.#size;
  }

  /** Its writes as the native side reads them. */
  get frame(): Uint8Array {
    return this.#acts.frame;
  }
}

/**
 * Puts and removes, applied all or none by `Namespace.write`: in one round
 * trip when one shard holds their keys, as one transaction across the
 * shards otherwise.
 */
export class Batch extends Writes {
  /** Tells the kinds of batch apart: a `Guarded` one is no `Batch`. */
  declare private readonly batch: never;
}

/**
 * Writes whose conditions the shard checks as it applies them.
 *
 * `Namespace.run` applies them all, in order, or, when a condition does not
 * hold, none. One round trip, and nothing comes between the check and the
 * writes; their keys must all lie on one shard.
 */
export class Guarded extends Writes {
  declare private readonly guarded: never;

  /**
   * Sets `key` of `map` to `value` if it holds nothing: otherwise the whole
   * batch fails as `"taken"`.
   */
  insert<K, V>(map: Map<K, V>, key: K, value: V): this {
    const bytes = map.value.toBytes(value);
    this.act("insert", map.key(key)).bytes(bytes);
    return this;
  }

  /**
   * Adds `by` to the counter `key` of `map` holds, none being zero. The
   * batch fails as `"not-an-integer"` or `"overflow"`.
   */
  add<K>(map: Map<K, bigint>, key: K, by: bigint): this {
    this.act("add", counted(map).key(key)).signed(by);
    return this;
  }

  /**
   * `add`, failing the batch as `"out-of-bounds"` when the sum would leave
   * `within`: a balance spent only if it is enough.
   */
  addWithin<K>(map: Map<K, bigint>, key: K, by: bigint, within: Within): this {
    if (within.least > within.most) {
      throw new RangeError(`nothing lies between ${within.least} and ${within.most}`);
    }
    this.act("addWithin", counted(map).key(key))
      .signed(by)
      .signed(within.least)
      .signed(within.most);
    return this;
  }
}

/** `map`, if its values are counters. */
function counted<K>(map: Map<K, bigint>): Map<K, bigint> {
  if (!("counts" in (map.value as Partial<Counter<bigint>>))) {
    throw new TypeError("the map's values are no counters");
  }
  return map;
}
