/** Sets: whether something is there, and nothing more about it. */

import { type Bounds, type KeyType, type RangeOptions, t, type TypedMap } from "@oleaph/data";
import { Standard } from "@oleaph/data/wire";
import * as db from "./db.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";

/** The things that are in it, each once and in order: what {@link defineSet} defines. */
export class TypedSet<T> implements Of<TypedSet<T>> {
  readonly #scope: Scope;
  readonly #type: KeyType<T>;
  readonly #items: TypedMap<T, true>;

  constructor(scope: Scope, type: KeyType<T>) {
    this.#scope = scope;
    this.#type = type;
    this.#items = scope.holding(Standard.set, type, t.empty);
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): TypedSet<T> {
    return new TypedSet(this.#scope.of(...key), this.#type);
  }

  inPlot<P>(type: KeyType<P>, plot: P): TypedSet<T> {
    return new TypedSet(this.#scope.inPlot(type, plot), this.#type);
  }

  /** The prefix of its keys. */
  get prefix(): Uint8Array {
    return this.#items.prefix;
  }

  /** Puts `item` in the set: whether it was not there before. */
  add(item: T): boolean {
    return db.put(this.#items, item, true) === undefined;
  }

  /** Whether `item` is in the set. */
  has(item: T): boolean {
    return db.get(this.#items, item) !== undefined;
  }

  /** Takes `item` out of the set: whether it was there. */
  delete(item: T): boolean {
    return db.delete(this.#items, item) !== undefined;
  }

  /** The items that `options` ask for, in order. */
  range(options: RangeOptions<T> = {} as RangeOptions<T>): T[] {
    return db.range(this.#items, options).map(([item]) => item);
  }

  /** Takes out the items that `options` ask for, the first `limit` in order, or all: how many there were. */
  deleteRange(options: Bounds<T> & { readonly limit?: number } = {} as Bounds<T>): number {
    return db.deleteRange(this.#items, options);
  }
}

/**
 * The set named `name`, of things of the type given:
 *
 * ```ts
 * const likes = defineSet("likes", t.text);
 * likes.of(post).add(user); // whether they did not like it before
 * ```
 */
export function defineSet<T>(name: string, type: KeyType<T>): TypedSet<T> {
  return new TypedSet(Scope.named(name), type);
}
