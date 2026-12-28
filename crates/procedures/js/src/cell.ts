/** Cells: one value. */

import { type KeyType, t, type TypedMap, type ValueType } from "@oleaph/data";
import { Standard } from "@oleaph/data/wire";
import * as db from "./db.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";

/** One value, or none: what {@link defineCell} defines. */
export class TypedCell<V> implements Of<TypedCell<V>> {
  readonly #scope: Scope;
  readonly #type: ValueType<V>;
  readonly #held: TypedMap<true, V>;

  constructor(scope: Scope, type: ValueType<V>) {
    this.#scope = scope;
    this.#type = type;
    this.#held = scope.holding(Standard.cell, t.empty, type);
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): TypedCell<V> {
    return new TypedCell(this.#scope.of(...key), this.#type);
  }

  inPlot<P>(type: KeyType<P>, plot: P): TypedCell<V> {
    return new TypedCell(this.#scope.inPlot(type, plot), this.#type);
  }

  /** @internal The map that keeps its value, under one key. */
  get held(): TypedMap<true, V> {
    return this.#held;
  }

  /** Its key. */
  get prefix(): Uint8Array {
    return this.#held.prefix;
  }

  /** The value it holds, if any. */
  get(): V | undefined {
    return db.get(this.#held, true);
  }

  /** Has it hold `value`: the value it held. */
  set(value: V, options: db.PutOptions = {}): V | undefined {
    return db.put(this.#held, true, value, options);
  }

  /** Has it hold nothing: the value it held. */
  delete(): V | undefined {
    return db.delete(this.#held, true);
  }

  /** Adds `by` to the `t.i64` it holds, none being zero: the sum. */
  add(this: TypedCell<bigint>, by: bigint): bigint {
    return db.add(this.#held, true, by);
  }
}

/**
 * The cell named `name`, of a value of the type given. It is written whole
 * each time, so it suits what is small: 64 KiB at most, as a guide.
 *
 * ```ts
 * const settings = defineCell("settings", t.json<Settings>());
 * const views = defineCell("views", t.i64);
 * settings.set({ theme: "dark" });
 * views.of(page).add(1n);
 * ```
 */
export function defineCell<V>(name: string, type: ValueType<V>): TypedCell<V> {
  return new TypedCell(Scope.named(name), type);
}
