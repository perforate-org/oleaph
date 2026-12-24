/** A cluster joined, and typed reads and writes of its namespaces. */

import type { Bounds, IntegerLayout, TypedMap } from "@oleaph/data";
import { setTimeout as pause } from "node:timers/promises";

import * as native from "../native/binding.cjs";
import { Batch, type SumLimits } from "./batch.ts";
import { Calls } from "./calls.ts";
import { answered, OleaphError, returned } from "./error.ts";
import { type Reader, Writer } from "./frame.ts";
import { Graph } from "./graph.ts";
import { putGql, putSql, type QueryResult, readResult } from "./query.ts";
import type { QueryParameter } from "./query/value.ts";

/** How to join a cluster. */
export type ConnectOptions = {
  /**
   * The directory the client keeps its secret key in, made when there is
   * none: the nodes let it in by the public key {@link clientKey} gives.
   */
  keyDir: string;
  /** The nodes it asks first where the shards are: `<id>=<addr>,<key>`. */
  peers?: readonly string[];
  /**
   * Files of the charters it believes, of Byzantine fault tolerant
   * namespaces or of the global registry that names them.
   */
  charters?: readonly string[];
};

/**
 * The public key of the client whose secret key is in `keyDir`, made when
 * there is none, for a node's `--client`.
 */
export function clientKey(keyDir: string): string {
  return returned(() => native.clientKey(keyDir));
}

/** Joins a cluster. */
export async function connect(options: ConnectOptions): Promise<Cluster> {
  const { keyDir, peers = [], charters = [] } = options;
  const calls = new Calls();
  const joined = native.connect(keyDir, [...peers], [...charters], calls.take);
  return new Cluster(await answered(joined), calls);
}

/**
 * A cluster joined. Calls share its connections, so a program needs one;
 * `using` closes it.
 */
export class Cluster implements Disposable {
  readonly #native: native.Cluster;
  readonly #calls: Calls;

  /** @internal */
  constructor(joined: native.Cluster, calls: Calls) {
    this.#native = joined;
    this.#calls = calls;
  }

  /** The namespace named `name`. */
  async namespace(name = "default"): Promise<Namespace> {
    return new Namespace(await answered(this.#native.namespace(name)), this.#calls);
  }

  /**
   * Leaves the cluster: calls under way finish, and later ones fail as
   * `"closed"`.
   */
  close(): void {
    this.#native.close();
  }

  [Symbol.dispose](): void {
    this.close();
  }
}

/**
 * How many times an update is tried before it gives up as `"conflict"`,
 * and the pauses between, in milliseconds, doubled up to the most: as the
 * Rust client's `Direct::change`.
 */
const TRIES = 96;
const FIRST_PAUSE = 1;
const MOST_PAUSE = 100;

/** Typed reads and writes of the maps in one namespace, and its graph. */
export class Namespace {
  readonly #native: native.Namespace;
  readonly #calls: Calls;

  /** @internal */
  constructor(namespace: native.Namespace, calls: Calls) {
    this.#native = namespace;
    this.#calls = calls;
  }

  /** The frame that answers the call `begin` makes. */
  #read(begin: (id: number) => void): Promise<Reader> {
    return this.#calls.read(begin);
  }

  /** The namespace's graph. */
  get graph(): Graph {
    return new Graph(this.#native, this.#calls);
  }

  /**
   * What the namespace's graph answers `query`, in GQL (ISO/IEC 39075),
   * whose parameters `$name` are the values of `parameters`:
   *
   * ```ts
   * const query = "MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name";
   * const { rows } = await db.gql(query, { age: 30 });
   * rows; // [{ name: "Alice" }, ...]
   * ```
   *
   * It sees the graph as of one moment, whichever shards hold it. One that
   * changes the graph (`INSERT`, `MERGE`, `SET`, `REMOVE`, `DELETE`) makes all
   * its changes at one moment, or none. Give what comes from outside as a
   * parameter, never as a part of `query`. A query that is not valid or not
   * supported fails as `"invalid-argument"`, and one that fails over the
   * values it finds as `"query-failed"`.
   */
  async gql(query: string, parameters: Readonly<Record<string, QueryParameter>> = {}): Promise<QueryResult> {
    return this.#query(putGql(query, parameters));
  }

  /**
   * What the namespace's graph answers `query`, in SQL, whose parameters
   * `$1`, `$2`, … are `parameters` in their order:
   *
   * ```ts
   * const result = await db.sql("SELECT name FROM person WHERE age > $1", [30]);
   * ```
   *
   * Each label is a table: one of nodes has their properties as its columns,
   * and one of edges has `id`, `src` and `dst` too. It answers, changes the
   * graph and fails as {@link Namespace.gql} does.
   */
  async sql(query: string, parameters: readonly QueryParameter[] = []): Promise<QueryResult> {
    return this.#query(putSql(query, parameters));
  }

  /** What the query that `asked` lays out answers. */
  async #query({ frame }: Writer): Promise<QueryResult> {
    return readResult(await this.#read((id) => this.#native.query(id, frame)));
  }

  /** The value `key` of `map` holds, or `undefined` if it holds none. */
  async get<K, V>(map: TypedMap<K, V>, key: K): Promise<V | undefined> {
    const held = await this.#calls.answer((id) => this.#native.get(id, map.key(key)));
    return held === undefined ? undefined : map.value.fromBytes(held);
  }

  /**
   * The values `keys` of `map` hold, in their order: one round trip to each
   * shard they lie on, read at one version of it.
   */
  async getMany<K, V>(map: TypedMap<K, V>, keys: readonly K[]): Promise<Array<V | undefined>> {
    const asked = keys.reduce((frame, key) => frame.bytes(map.key(key)), new Writer());
    const read = await this.#read((id) => this.#native.getMany(id, asked.frame));
    return keys.map(() => {
      const held = read.held();
      return held === undefined ? undefined : map.value.fromBytes(held);
    });
  }

  /**
   * The entries of `map` within `bounds`, in key order:
   *
   * ```ts
   * await db.range(scores, { prefix: ["alice"] });
   * await db.range(scores, { gte: ["alice", 1], lt: ["alice", 10] });
   * ```
   *
   * They are read at one version of the shard that holds them: one round
   * trip, and one more to each further shard they lie on. For more entries
   * than fit in memory, see {@link Namespace.scan}.
   */
  async range<K, V>(map: TypedMap<K, V>, bounds: Bounds<K> = {}): Promise<Array<[K, V]>> {
    const span = map.span(bounds);
    if (span === undefined) {
      return [];
    }
    const { start, end } = span;
    return [...typed(map, await this.#read((id) => this.#native.range(id, start, end)))];
  }

  /**
   * The entries {@link Namespace.range} reads, a page of about a megabyte at
   * a time as they are taken: `for await (const [key, value] of db.scan(scores))`.
   * Each page is read at a version of its own, so a write meanwhile may show
   * in a later page.
   */
  async *scan<K, V>(map: TypedMap<K, V>, bounds: Bounds<K> = {}): AsyncGenerator<[K, V], void> {
    const span = map.span(bounds);
    let next = span?.start;
    while (next !== undefined) {
      const start = next;
      const page = await this.#read((id) => this.#native.page(id, start, span?.end));
      next = page.held();
      yield* typed(map, page);
    }
  }

  /** Sets `key` of `map` to `value`, whatever it holds. */
  async put<K, V>(map: TypedMap<K, V>, key: K, value: V): Promise<void> {
    await this.write(new Batch().put(map, key, value));
  }

  /** Sets `key` of `map` to `value`, or fails as `"already-exists"` if it holds one. */
  async insert<K, V>(map: TypedMap<K, V>, key: K, value: V): Promise<void> {
    await this.write(new Batch().insert(map, key, value));
  }

  /**
   * Adds `by` to the integer that `key` of `map` holds, or to zero if it holds
   * none, and answers the sum. It fails as `"out-of-range"` when the sum would
   * leave `limits`, or what the type of the map's values holds.
   *
   * The shard adds, so adds made at once all count.
   */
  async add<K, N extends number | bigint>(
    map: TypedMap<K, N>,
    key: K,
    by: N,
    limits: SumLimits<N> = {},
  ): Promise<N> {
    const { frame } = new Batch().add(map, key, by, limits);
    const sums = await this.#read((id) => this.#native.write(id, frame));
    const { narrow } = map.value as IntegerLayout<N>;
    return narrow(sums.signed());
  }

  /** Deletes `key` of `map`, if it holds anything. */
  async delete<K, V>(map: TypedMap<K, V>, key: K): Promise<void> {
    await this.write(new Batch().delete(map, key));
  }

  /**
   * Applies `batch`, all of it or none: one round trip when one shard holds
   * its keys, one transaction across the shards otherwise.
   */
  async write(batch: Batch): Promise<void> {
    await this.#calls.answer((id) => this.#native.write(id, batch.frame));
  }

  /**
   * Gives `key` of `map` the value `change` makes of the one it holds, and
   * answers it: `undefined` is no value, of a key that holds none or that is
   * to be deleted.
   *
   * ```ts
   * await db.update(users, 1, (user) => ({ ...user, visits: (user?.visits ?? 0) + 1 }));
   * ```
   *
   * If another write to the key comes between, `change` is asked again about
   * the new value, so it should depend on its input alone. It may be `async`.
   * An update takes two round trips, or one when the value stays as it is;
   * {@link Namespace.add} and {@link Namespace.insert} do theirs in one.
   */
  async update<K, V, R extends V | undefined>(
    map: TypedMap<K, V>,
    key: K,
    change: (held: V | undefined) => R | Promise<R>,
  ): Promise<R> {
    const place = map.key(key);
    let rest = FIRST_PAUSE;
    for (let tried = 1; ; tried += 1) {
      const look = await answered(this.#native.look(place));
      const held = look.held() ?? undefined;
      const value = await change(held && map.value.fromBytes(plain(held)));
      const next = value === undefined ? undefined : map.value.toBytes(value);
      if (alike(held, next)) {
        return value;
      }
      const { frame } =
        value === undefined ? new Batch().delete(map, key) : new Batch().put(map, key, value);
      try {
        await this.#calls.answer((id) => look.write(id, frame));
        return value;
      } catch (error) {
        const again = error instanceof OleaphError && error.code === "conflict";
        if (!again || tried === TRIES) {
          throw error;
        }
      }
      await pause(rest);
      rest = Math.min(rest * 2, MOST_PAUSE);
    }
  }
}

/** Whether a key that holds `held` holds `next` as well. */
function alike(held: Uint8Array | undefined, next: Uint8Array | undefined): boolean {
  return held === undefined || next === undefined
    ? held === next
    : Buffer.compare(held, next) === 0;
}

/** `bytes` as a plain array, whose `slice` copies as a `Buffer`'s does not. */
function plain(bytes: Uint8Array): Uint8Array {
  return new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length);
}

/** The entries of `map` that `frame` holds. */
function* typed<K, V>(map: TypedMap<K, V>, frame: Reader): Generator<[K, V], void> {
  while (frame.more) {
    yield [map.readKey(frame.bytes()), map.value.fromBytes(frame.bytes())];
  }
}
