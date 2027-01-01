/**
 * Caches: results of a function that only reads, which the node keeps in memory
 * until something that the function read changes.
 */

import * as resultsHost from "oleaph:db/results@0.1.0";
import type { ValueType } from "@oleaph/data";
import { hosted } from "./build.ts";
import { Failed } from "./call.ts";
import { answering } from "./procedures.ts";
import type { ScopeKey } from "./scope.ts";

/** The procedure that the database calls to work a result out: no one else may. */
const PROCEDURE = "oleaph:result";

const results = hosted(resultsHost);
const [utf8, fromUtf8] = [new TextEncoder(), new TextDecoder("utf-8", { fatal: true })];

/** How JSON carries an argument: a bigint and bytes, which it has not, in an object. */
type Told = string | number | { readonly n: string } | { readonly b: readonly number[] };

function told(argument: ScopeKey): Told {
  if (typeof argument === "bigint") return { n: argument.toString() };
  if (argument instanceof Uint8Array) return { b: [...argument] };
  if (typeof argument === "string" || (typeof argument === "number" && Number.isFinite(argument))) return argument;
  throw new TypeError(`a cache takes text, numbers and bytes as arguments, and no ${argument}`);
}

function heard(argument: Told): ScopeKey {
  if (typeof argument !== "object") return argument;
  return "n" in argument ? BigInt(argument.n) : Uint8Array.from(argument.b);
}

/** Where a cache lies that a structure has: the structure's kind, path and name, and the cache's path. */
type Site = readonly [kind: string, path: Uint8Array, name: Uint8Array, cache: Uint8Array];

/** The caches that stand alone, by name. */
const alone = new Map<string, TypedCache<never, unknown>>();

/** What makes the structures of each kind again: their caches, by path. */
const kinds = new Map<string, (path: Uint8Array, name: Uint8Array) => Making | undefined>();

/** Has `make` make the structures of the kind `kind` in the instances that work out their results. */
export function makes(kind: string, make: (path: Uint8Array, name: Uint8Array) => Making | undefined): void {
  kinds.set(kind, make);
}

/** The cache `name`, or the one at `site`. */
function found(name: string, site: Site | undefined): TypedCache<never, unknown> | undefined {
  if (site === undefined) return alone.get(name);
  const [kind, path, of, cache] = site;
  return kinds.get(kind)?.(path, of)?.at(cache);
}

/** The caches of one structure, as it is made. */
export class Making {
  readonly #structure: [kind: string, path: Uint8Array, name: Uint8Array];
  readonly #caches: [path: Uint8Array, cache: TypedCache<never, unknown>][] = [];

  constructor(...structure: [kind: string, path: Uint8Array, name: Uint8Array]) {
    this.#structure = structure;
  }

  /** The cache `name` at `path`, as a function. */
  cache<A extends ScopeKey[], V>(
    path: Uint8Array,
    name: string,
    type: ValueType<V>,
    work: (...args: A) => V,
  ): (...args: A) => V {
    const cache = new TypedCache(`${this.#structure[0]}.${name}`, type, work, [...this.#structure, path]);
    this.#caches.push([path, cache]);
    return (...args) => cache.get(...args);
  }

  /** The cache at `path`. */
  at(path: Uint8Array): TypedCache<never, unknown> | undefined {
    const same = (other: Uint8Array) => other.length === path.length && other.every((byte, at) => byte === path[at]);
    return this.#caches.find(([other]) => same(other))?.[1];
  }
}

/** Results of a function that only reads: what {@link defineCache} defines. */
export class TypedCache<A extends ScopeKey[], V> {
  readonly #name: string;
  readonly #type: ValueType<V>;
  readonly #work: (...args: A) => V;
  readonly #site: Site | undefined;

  constructor(name: string, type: ValueType<V>, work: (...args: A) => V, site?: Site) {
    this.#name = name;
    this.#type = type;
    this.#work = work;
    this.#site = site;
  }

  /** What the function returns for `args`: as it is kept, or worked out now. */
  get(...args: A): V {
    const asked = [args.map(told), this.#site?.map(told)];
    let result: Uint8Array;
    try {
      result = results.get(this.#name, utf8.encode(JSON.stringify(asked)));
    } catch (error) {
      const why = typeof error === "object" && error !== null && "payload" in error ? error.payload : error;
      // The runtime's bytes are of another realm: they are no `Uint8Array` of this one.
      throw ArrayBuffer.isView(why) ? new Failed(fromUtf8.decode(why)) : error;
    }
    return this.#type.value.fromBytes(result);
  }

  /** @internal The bytes of what the function returns for `args`. */
  work(args: ScopeKey[]): Uint8Array {
    const result: unknown = this.#work(...(args as A));
    if (result instanceof Promise) {
      throw new Failed(`the function of the cache ${this.#name} is async: nothing waits for what it has yet to do`);
    }
    return this.#type.value.toBytes(result as V);
  }
}

answering((procedure, [name, argument]) => {
  if (procedure !== PROCEDURE || name === undefined || argument === undefined) return undefined;
  const [args, site] = JSON.parse(fromUtf8.decode(argument)) as [Told[], Told[]?];
  const named = fromUtf8.decode(name);
  const cache = found(named, site?.map(heard) as unknown as Site | undefined);
  if (cache === undefined) {
    throw new Failed(`no cache ${named} is defined as the app starts: define it outside of what handles a call`);
  }
  return cache.work(args.map(heard));
});

/**
 * The cache named `name`, of what `work` returns, which is of the type given:
 *
 * ```ts
 * const top = defineCache("top", t.json<Row[]>(), (game: string) =>
 *   scores.of(game).range({ reverse: true, limit: 100 }).map(toRow),
 * );
 * top.get("chess");
 * ```
 *
 * The node keeps the result for each of the arguments, in memory, and drops it
 * with the first change to anything that `work` read: what `get` returns is
 * never older than what `work` would return now. Results are kept for calls that
 * only read. In a call that writes, `work` runs each time.
 *
 * `work` runs in an instance of the app of its own, so it sees no variable that
 * the call set. It only reads, and what it returns may depend on its arguments
 * and on data alone: it fails if it asks for the time, for who called or for
 * something random. Define caches where the module starts, not within a call.
 */
export function defineCache<A extends ScopeKey[], V>(
  name: string,
  type: ValueType<V>,
  work: (...args: A) => V,
): TypedCache<A, V> {
  const cache = new TypedCache(name, type, work);
  if (alone.has(name)) throw new Error(`two caches are named ${name}`);
  alone.set(name, cache);
  return cache;
}
