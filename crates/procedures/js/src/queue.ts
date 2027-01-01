/** Queues: first in, first out. */

import { type KeyType, readLimit, t, type TypedMap, type ValueType } from "@oleaph/data";
import { Standard } from "@oleaph/data/wire";
import type { Paged } from "./formats.ts";
import { items } from "./items.ts";
import { Records, type State, Walk } from "./records.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";

/** Values in line, added at the end and taken from the front: what {@link defineQueue} defines. */
export class TypedQueue<V> implements Of<TypedQueue<V>>, Paged<V> {
  readonly #scope: Scope;
  readonly #type: ValueType<V>;
  readonly #records: Records<V>;
  /** @internal */
  readonly held: TypedMap<number, V>;

  constructor(scope: Scope, type: ValueType<V>) {
    this.#scope = scope;
    this.#type = type;
    this.held = scope.holding(Standard.queue, t.u32, type);
    this.#records = new Records(this.held);
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): TypedQueue<V> {
    return this.over(this.#scope.of(...key));
  }

  inPlot<P>(type: KeyType<P>, plot: P): TypedQueue<V> {
    return this.over(this.#scope.inPlot(type, plot));
  }

  /** @internal */
  over(scope: Scope): TypedQueue<V> {
    return new TypedQueue(scope, this.#type);
  }

  /** @internal */
  rewrite(page: number | undefined, writing: number): void {
    this.#records.rewrite(page, writing);
  }

  /** The prefix of its keys. */
  get prefix(): Uint8Array {
    return this.held.prefix;
  }

  /** How many values are in it. */
  get length(): number {
    const { next, head } = this.#records.state;
    return next - head;
  }

  /** Adds `value` at the end. */
  push(value: V): void {
    this.pushMany([value]);
  }

  /** Adds each of `values` at the end. It takes much less time than a {@link push} for each. */
  pushMany(values: Iterable<V>): void {
    const state = this.#records.state;
    // Nobody asks when a value came, so that is not told apart.
    if (this.#records.append(state, items(values), 0) > 0) {
      this.#records.state = state;
    }
  }

  /** The value at the front, which stays there. */
  peek(): V | undefined {
    const front = this.#front(this.#records.state);
    const bytes = front.step(Infinity);
    return bytes && this.#records.value(front.format, bytes);
  }

  /** Takes the value at the front. */
  pop(): V | undefined {
    return this.popMany(1)[0];
  }

  /** Takes the first `limit` values, or as many as there are, in order. */
  popMany(limit: number): V[] {
    const state = this.#records.state;
    const [front, end] = [this.#front(state), state.head + (readLimit({ limit }) ?? 0)];
    const taken: V[] = [];
    for (let bytes = front.step(end); bytes !== undefined; bytes = front.step(end)) {
      taken.push(this.#records.value(front.format, bytes));
    }
    const place = front.place;
    if (taken.length === 0) {
      return taken;
    }
    if (place === undefined) {
      this.#records.erase();
    } else {
      const { page, at, times } = place;
      this.#records.release({ ...state, head: front.number, at, times }, page);
    }
    return taken;
  }

  /** Takes every value out. */
  clear(): void {
    this.#records.erase();
  }

  /** The values from the front on. */
  #front(state: State): Walk {
    return new Walk(this.#records, state.start, state.end).toFront(state);
  }
}

/**
 * The queue named `name`, of values of the type given: the players that wait
 * for a match, or requests to deal with in order.
 *
 * ```ts
 * const waiting = defineQueue("waiting", t.text);
 * waiting.of(game).push(player);
 * if (waiting.of(game).length >= 2) start(waiting.of(game).popMany(2));
 * ```
 */
export function defineQueue<V>(name: string, type: ValueType<V>): TypedQueue<V> {
  return new TypedQueue(Scope.named(name), type);
}
