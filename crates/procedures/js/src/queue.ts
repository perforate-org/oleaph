/** Queues: first in, first out. */

import { type KeyType, readLimit, type ValueType } from "@oleaph/data";
import { Standard } from "@oleaph/data/wire";
import { items } from "./items.ts";
import { Records, type State, Walk } from "./records.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";

/** Values in line, added at the end and taken from the front: what {@link defineQueue} defines. */
export class TypedQueue<V> implements Of<TypedQueue<V>> {
  readonly #scope: Scope;
  readonly #type: ValueType<V>;
  readonly #records: Records;

  constructor(scope: Scope, type: ValueType<V>) {
    this.#scope = scope;
    this.#type = type;
    this.#records = new Records(scope, Standard.queue);
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): TypedQueue<V> {
    return new TypedQueue(this.#scope.of(...key), this.#type);
  }

  inPlot<P>(type: KeyType<P>, plot: P): TypedQueue<V> {
    return new TypedQueue(this.#scope.inPlot(type, plot), this.#type);
  }

  /** The prefix of its keys. */
  get prefix(): Uint8Array {
    return this.#records.prefix;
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
    const bytes = items(values).map((value) => this.#type.value.toBytes(value));
    // Nobody asks when a value came, so that is not told apart.
    if (this.#records.append(state, bytes, 0) > 0) {
      this.#records.state = state;
    }
  }

  /** The value at the front, which stays there. */
  peek(): V | undefined {
    const bytes = this.#front(this.#records.state).step(Infinity);
    return bytes && this.#type.value.fromBytes(bytes);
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
      taken.push(this.#type.value.fromBytes(bytes));
    }
    const place = front.place;
    if (taken.length === 0) {
      return taken;
    }
    if (place === undefined) {
      this.#records.erase();
    } else {
      const [page, at] = place;
      this.#records.release({ ...state, head: front.number, at }, page);
    }
    return taken;
  }

  /** Takes every value out. */
  clear(): void {
    this.#records.erase();
  }

  /** The values from the front on. */
  #front({ start, end, head, at }: State): Walk {
    return new Walk(this.#records, start, end).from(head, at);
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
