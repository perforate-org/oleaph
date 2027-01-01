/** Journals: records that are only ever added. */

import { type Bounds, type KeyType, type RangeOptions, readLimit, t, type TypedMap, type ValueType } from "@oleaph/data";
import { Standard } from "@oleaph/data/wire";
import * as db from "./db.ts";
import type { Paged } from "./formats.ts";
import { items } from "./items.ts";
import { Records, type State } from "./records.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";

/** What of a journal is kept: all without either. */
export interface JournalOptions {
  /** Only the last so many records are kept. */
  readonly maxLength?: number;
  /** A record is kept for so many milliseconds. The database frees what older ones took by itself. */
  readonly maxAge?: number;
}

/** The most pages one write lets go of, beside as many as it took: as the Rust SDK's. */
const RELEASED = 64;

/** Records in the order they came, each with a number: what {@link defineJournal} defines. */
export class TypedJournal<V> implements Of<TypedJournal<V>>, Paged<V> {
  readonly #scope: Scope;
  readonly #type: ValueType<V>;
  readonly #options: JournalOptions;
  readonly #records: Records<V>;
  /** @internal */
  readonly held: TypedMap<number, V>;

  constructor(scope: Scope, type: ValueType<V>, options: JournalOptions = {}) {
    this.#scope = scope;
    this.#type = type;
    this.#options = options;
    this.held = scope.holding(Standard.journal, t.u32, type);
    this.#records = new Records(this.held);
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): TypedJournal<V> {
    return this.over(this.#scope.of(...key));
  }

  inPlot<P>(type: KeyType<P>, plot: P): TypedJournal<V> {
    return this.over(this.#scope.inPlot(type, plot));
  }

  /** @internal */
  over(scope: Scope): TypedJournal<V> {
    return new TypedJournal(scope, this.#type, this.#options);
  }

  /** @internal */
  rewrite(page: number | undefined, writing: number): void {
    this.#records.rewrite(page, writing);
  }

  /** The prefix of its keys. */
  get prefix(): Uint8Array {
    return this.held.prefix;
  }

  /** Adds `value` at the end: its number. */
  append(value: V): number {
    return this.appendMany([value]);
  }

  /**
   * Adds each of `values` at the end: the number of the first, which the others
   * go on from. It takes much less time than an {@link append} for each.
   */
  appendMany(values: Iterable<V>): number {
    const { maxAge } = this.#options;
    const [state, now] = [this.#records.state, Number(db.now())];
    const first = state.next;
    const grown = this.#records.append(state, items(values), now, maxAge === undefined ? {} : { expiresIn: maxAge });
    if (grown > 0) {
      this.#records.release(state, this.#outlived(state, now, grown + RELEASED));
    } else if (maxAge !== undefined) {
      // Its last page may expire, and the number with it.
      this.#records.state = state;
    }
    return first;
  }

  /** The record `number`, if there was one and it is kept. */
  get(number: number): V | undefined {
    return this.range({ gte: number, lte: number })[0]?.[1];
  }

  /** The last `limit` records with their numbers, in order. */
  last(limit: number): Array<[number, V]> {
    return this.range({ limit, reverse: true }).reverse();
  }

  /**
   * The records whose numbers `options` ask for, with those:
   *
   * ```ts
   * messages.range({ gt: read, limit: 100 }); // what is new
   * messages.range({ lt: oldest, limit: 50, reverse: true }); // what was before
   * ```
   */
  range(options: Exclude<RangeOptions<number>, { prefix: unknown }> = {}): Array<[number, V]> {
    const [state, now] = [this.#records.state, Number(db.now())];
    let [start, end] = numbers(options);
    start = Math.max(start, this.#first(state));
    end = Math.min(end, state.next);
    const limit = readLimit(options) ?? Infinity;
    if (options.reverse) {
      // No number is left out, but for those of records no longer kept.
      start = Math.max(start, end - limit);
    }
    const read: Array<[number, V]> = [];
    if (start >= end || limit === 0) {
      return read;
    }
    const walk = this.#records.from(state, start);
    while (read.length < limit) {
      const number = walk.number;
      const bytes = walk.step(end);
      if (bytes === undefined) break;
      if (this.#lives(walk.came, now)) {
        read.push([number, this.#records.value(walk.format, bytes)]);
      }
    }
    return options.reverse ? read.reverse() : read;
  }

  /** Takes every record out. The next one's number goes on from theirs. */
  clear(): void {
    this.#records.clear();
  }

  /** Removes the journal, as if there had never been one: it takes no space, and the next record is number 0. */
  delete(): void {
    this.#records.erase();
  }

  /** The first record to be read, of those there are. */
  #first({ next }: State): number {
    return Math.max(next - (this.#options.maxLength ?? Infinity), 0);
  }

  /** Whether a record that came at `came` is still to be read at `now`. */
  #lives(came: number, now: number): boolean {
    const { maxAge } = this.#options;
    return maxAge === undefined || came + Math.ceil(maxAge) > now;
  }

  /** The first page that has a record to keep, or that comes after `most` that have none. */
  #outlived(state: State, now: number, most: number): number {
    const first = this.#first(state);
    let start = state.start;
    for (let gone = 0; gone < most && start < state.end - 1; gone += 1) {
      const page = this.#records.page(start);
      if (page === undefined) {
        start = this.#records.living(start, state.end);
      } else if (page.next <= first || !this.#lives(page.last, now)) {
        start += 1;
      } else {
        break;
      }
    }
    return start;
  }
}

/** The numbers in `bounds`: from the first to before the second. */
function numbers({ gte, gt, lte, lt }: Bounds<number>): [number, number] {
  const start = Math.max(gte ?? 0, gt === undefined ? 0 : gt + 1);
  const end = Math.min(lt ?? Infinity, lte === undefined ? Infinity : lte + 1);
  return [start, end];
}

/**
 * The journal named `name`, of records of the type given: the messages of a
 * room, the versions of a note, or what was done and by whom. The first is
 * number 0, and a record's number is never another's.
 *
 * ```ts
 * const messages = defineJournal("messages", t.json<Message>(), { maxLength: 10_000 });
 * messages.of(room).append({ from: "ann", text: "hello" }); // its number
 * messages.of(room).last(50);
 * ```
 */
export function defineJournal<V>(name: string, type: ValueType<V>, options?: JournalOptions): TypedJournal<V> {
  return new TypedJournal(Scope.named(name), type, options);
}
