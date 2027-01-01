/**
 * Where a structure keeps its data, apart from every other's: the layout of
 * `oleaph-procedure`'s `Scope`, which says why no two share a key.
 */

import { type KeyType, t, TypedMap, type ValueType } from "@oleaph/data";
import { SCOPE, Standard, Step } from "@oleaph/data/wire";
import { TypedCell } from "./cell.ts";
import { TypedJournal, type JournalOptions } from "./journal.ts";
import { Limit, type Rate } from "./limit.ts";
import { TypedQueue } from "./queue.ts";
import { Making } from "./results.ts";
import { TypedSet } from "./set.ts";
import { Volume } from "./volume.ts";

/** What a scope may be split by: text, integers and bytes. */
export type ScopeKey = string | number | bigint | Uint8Array;

/** What can be had for each key, as many as there are: the likes of one post. */
export interface Of<T> {
  /**
   * The one for `key`, or for several parts: `messages.of(room)`. A number and
   * a `bigint` of the same value name the same one.
   */
  of(...key: [ScopeKey, ...ScopeKey[]]): T;
  /** The one in the plot `plot`: all that lies in one plot lies on one shard. */
  inPlot<P>(type: KeyType<P>, plot: P): T;
}

const utf8 = new TextEncoder();

/** A map of nothing that lies under `prefix`, to lay out keys with. */
const under = (prefix: Uint8Array) => new TypedMap(prefix, t.bytes.key, t.empty.value);

/** `path`, a step further: to `name`, which `step` says what it is. */
const further = (path: Uint8Array, step: number, name: Uint8Array) => under(Uint8Array.of(...path, step)).key(name);

/** The step that `key` names. */
function named(key: ScopeKey): [number, Uint8Array] {
  if (typeof key === "string") {
    return [Step.text, utf8.encode(key)];
  }
  if (key instanceof Uint8Array) {
    return [Step.bytes, key];
  }
  if (typeof key === "number" && !Number.isSafeInteger(key)) {
    throw new RangeError(`${key} is no integer that a scope is split by`);
  }
  return [Step.integer, utf8.encode(BigInt(key).toString())];
}

/**
 * Where a structure keeps its data: a place of its own in the app's area, for
 * the parts it is made of. What `defineType` hands the type it defines.
 */
export class Scope implements Of<Scope> {
  readonly #path: Uint8Array;
  /** The names on its path alone: the same for every key and in every plot. */
  readonly #name: Uint8Array;
  /** What makes the structure that the scope is of, or of a part of. */
  readonly #making: Making | undefined;

  private constructor(path: Uint8Array, name: Uint8Array, making?: Making) {
    this.#path = path;
    this.#name = name;
    this.#making = making;
  }

  /** The scope `name`. */
  static named(name: string): Scope {
    const start = Uint8Array.of(SCOPE);
    return new Scope(start, start).scope(name);
  }

  /** The bytes that every key of it begins with. */
  get prefix(): Uint8Array {
    return this.#path.slice();
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): Scope {
    const path = key.reduce<Uint8Array>((path, part) => further(path, ...named(part)), this.#path);
    return new Scope(path, this.#name, this.#making);
  }

  inPlot<P>(type: KeyType<P>, plot: P): Scope {
    return new Scope(under(this.#path).inPlot(type, plot).prefix, this.#name, this.#making);
  }

  /** The scope `name` within this one: for a structure that is a part of another. */
  scope(name: string): Scope {
    return this.#step(Step.name, utf8.encode(name));
  }

  /** The map `name` of the scope. */
  map<K, V>(name: string, key: KeyType<K>, value: ValueType<V>): TypedMap<K, V> {
    return this.scope(name).holding(Standard.map, key, value);
  }

  /** The set `name` of the scope. */
  set<T>(name: string, type: KeyType<T>): TypedSet<T> {
    return new TypedSet(this.scope(name), type);
  }

  /** The cell `name` of the scope. */
  cell<V>(name: string, type: ValueType<V>): TypedCell<V> {
    return new TypedCell(this.scope(name), type);
  }

  /** The volume `name` of the scope. */
  volume(name: string): Volume {
    return new Volume(this.scope(name));
  }

  /** The journal `name` of the scope. */
  journal<V>(name: string, type: ValueType<V>, options?: JournalOptions): TypedJournal<V> {
    return new TypedJournal(this.scope(name), type, options);
  }

  /** The queue `name` of the scope. */
  queue<V>(name: string, type: ValueType<V>): TypedQueue<V> {
    return new TypedQueue(this.scope(name), type);
  }

  /** The limit `name` of the scope. */
  limit(name: string, rate: Rate): Limit {
    return new Limit(this.scope(name), rate);
  }

  /**
   * The cache `name` of the scope, as {@link defineCache} has it: a function that
   * returns what `work` returns, as it is kept or worked out now. For a structure
   * that `defineType` defines, which makes it as it is made.
   */
  cache<A extends ScopeKey[], V>(name: string, type: ValueType<V>, work: (...args: A) => V): (...args: A) => V {
    if (this.#making === undefined) {
      throw new Error(`the cache ${name} is of no structure: make it in defineType, or with defineCache`);
    }
    return this.#making.cache(this.scope(name).#path, name, type, work);
  }

  /** @internal The names on its path alone. */
  get name(): Uint8Array {
    return this.#name.slice();
  }

  /** @internal The scope that lies at `path` and is named `name`. */
  static at(path: Uint8Array, name: Uint8Array): Scope {
    return new Scope(path, name);
  }

  /** @internal The scope of a structure of the kind `kind`, which lies at `path` and is named `name`. */
  static ofMade(kind: string, path: Uint8Array, name: Uint8Array): Scope {
    return new Scope(path, name, new Making(kind, path, name));
  }

  /** @internal What makes the structure that it is of, or of a part of. */
  get making(): Making | undefined {
    return this.#making;
  }

  /** @internal The keys of the structure `standard` over the scope. */
  holding<K, V>(
    standard: (typeof Standard)[keyof typeof Standard],
    key: KeyType<K>,
    value: ValueType<V>,
  ): TypedMap<K, V> {
    const [path, name] = [this.#path, this.#name].map((bytes) => Uint8Array.of(...bytes, standard));
    return new TypedMap(path as Uint8Array, key.key, value.value, name);
  }

  /** @internal The scope of a structure of the kind `kind` over this one. */
  ofKind(kind: string): Scope {
    const { path, name } = this.#stepped(Step.kind, utf8.encode(kind));
    return Scope.ofMade(kind, path, name);
  }

  #step(step: number, part: Uint8Array): Scope {
    const { path, name } = this.#stepped(step, part);
    return new Scope(path, name, this.#making);
  }

  #stepped(step: number, part: Uint8Array): { path: Uint8Array; name: Uint8Array } {
    return { path: further(this.#path, step, part), name: further(this.#name, step, part) };
  }
}
