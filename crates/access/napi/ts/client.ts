/** A cluster joined, and typed reads and writes of its spaces. */

import type { IntegerLayout, QueryParameter, QueryResult, RangeOptions, TypedMap } from "@oleaph/data";
import { asks, Writer } from "@oleaph/data/wire";

import * as native from "../native/binding.cjs";
import { isConflict, Outrun, retried } from "./again.ts";
import { Batch, type SumLimits } from "./batch.ts";
import { Calls } from "./calls.ts";
import { answered, returned } from "./error.ts";
import type { Answer } from "./frame.ts";
import { Graph } from "./graph.ts";
import { transact, type Transaction } from "./transaction.ts";
import { encodeWindow, entries } from "./window.ts";

/** The type of {@link DELETE}. */
export class Deletion {
  // A private field, so that no other value is one.
  readonly #deletes = true;
}

/** What {@link Space.update}'s function returns to delete the key. */
export const DELETE: Deletion = new Deletion();

const FORGOTTEN =
  "the function given to update returned nothing for a key that holds a value: " +
  "return the value to keep, or DELETE to delete the key";

/** The key a client goes by. */
export type KeyOptions = {
  /** The client's secret key, as {@link generateKey} makes one. */
  key?: string;
  /** A directory to keep the secret key in instead, made when there is none. */
  keyDir?: string;
};

/** How to join a cluster. */
export type ConnectOptions = KeyOptions & {
  /**
   * Files of the charters it believes, of Byzantine fault tolerant
   * spaces or of the global registry that names them. With one, the URL may
   * be left out, for those spaces.
   */
  charters?: readonly string[];
};

/** What {@link generateKey} returns. */
export type GeneratedKey = {
  /** What the client goes by: a secret, for `connect(url, { key })`. */
  key: string;
  /** What a node lets it in by, as `--client`. */
  publicKey: string;
};

/** A new key for a client. */
export function generateKey(): GeneratedKey {
  const { key, publicKey } = returned(() => native.newKey());
  return { key, publicKey };
}

/**
 * The public key that a node lets a client in by, as `--client`. The client is
 * the one that {@link connect} joins as, given the same options.
 */
export function publicKey(options: KeyOptions = {}): string {
  return returned(() => native.publicKey(options));
}

/**
 * Joins the cluster at `url`, which is what a node prints as it starts:
 *
 * ```ts
 * const cluster = await connect("oleaph://…@127.0.0.1:7000", { key });
 * ```
 *
 * More nodes may follow the first, each after a comma, and the space to use
 * may follow them: `oleaph://<id>@<host>:<port>,<id>@<host>:<port>/<space>`.
 * Without `url` it is the environment variable `OLEAPH_URL`, and without a key
 * in `options` that is `OLEAPH_KEY`.
 */
export async function connect(url?: string, options: ConnectOptions = {}): Promise<Cluster> {
  const { charters = [], ...holding } = options;
  const calls = new Calls();
  const joined = native.connect(url, holding, [...charters], calls.take);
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

  /** The space named `name`, or else the one that the URL names, or `default`. */
  async space(name?: string): Promise<Space> {
    return new Space(await answered(this.#native.space(name)), this.#calls);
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

/** Typed reads and writes of the maps in one space, and its graph. */
export class Space {
  readonly #native: native.Space;
  readonly #calls: Calls;

  /** @internal */
  constructor(space: native.Space, calls: Calls) {
    this.#native = space;
    this.#calls = calls;
  }

  /** The frame that answers the call `begin` makes. */
  #read(begin: (id: number) => void): Promise<Answer> {
    return this.#calls.read(begin);
  }

  /** The space's graph. */
  get graph(): Graph {
    return new Graph(this.#native, this.#calls);
  }

  /**
   * What the space's graph answers `query`, in GQL (ISO/IEC 39075),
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
    return this.#ask(asks.gql(query, parameters));
  }

  /**
   * The same in SQL, whose parameters `$1`, `$2`, … are `parameters` in order:
   *
   * ```ts
   * const result = await db.sql("SELECT name FROM person WHERE age > $1", [30]);
   * ```
   *
   * Each label is a table: one of nodes has their properties as its columns,
   * and one of edges has `id`, `src` and `dst` too. It answers, changes the
   * graph and fails as {@link Space.gql} does.
   */
  async sql(query: string, parameters: readonly QueryParameter[] = []): Promise<QueryResult> {
    return this.#ask(asks.sql(query, parameters));
  }

  async #ask<T>({ frame, read }: asks.Ask<T>): Promise<T> {
    return read(await this.#read((id) => this.#native.query(id, frame)));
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
   * The entries of `map` that `options` ask for, in key order:
   *
   * ```ts
   * await db.range(scores, { prefix: ["alice"] });
   * await db.range(scores, { gte: ["alice", 1], lt: ["alice", 10] });
   * await db.range(scores, { prefix: ["alice"], reverse: true, limit: 10 }); // the last ten
   * ```
   *
   * They are read at one version of the shard that holds them: one round
   * trip, and one more to each further shard they lie on. For more entries
   * than fit in memory, see {@link Space.scan}.
   */
  async range<K, V>(map: TypedMap<K, V>, options: RangeOptions<K> = {}): Promise<Array<[K, V]>> {
    const asked = encodeWindow(map, options);
    if (asked === undefined) {
      return [];
    }
    return [...entries(map, await this.#read((id) => this.#native.range(id, asked)))];
  }

  /**
   * The entries {@link Space.range} reads, a page of about a megabyte at
   * a time as they are taken: `for await (const [key, value] of db.scan(scores))`.
   * Each page is read at a version of its own, so a write meanwhile may show
   * in a later page.
   */
  async *scan<K, V>(
    map: TypedMap<K, V>,
    options: RangeOptions<K> = {},
  ): AsyncGenerator<[K, V], void> {
    let next = encodeWindow(map, options);
    while (next !== undefined) {
      const asked = next;
      const page = await this.#read((id) => this.#native.page(id, asked));
      next = page.held();
      yield* entries(map, page);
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
   * answers it. `change` is given `undefined` for a key that holds none, and
   * may return it to leave the key so. It returns {@link DELETE} to delete the
   * key: `undefined` for a key that holds a value is a `return` forgotten, and
   * throws a `TypeError`.
   *
   * ```ts
   * await db.update(users, 1, (user) => ({ ...user, visits: (user?.visits ?? 0) + 1 }));
   * ```
   *
   * If another write to the key comes between, `change` is asked again about
   * the new value, so it should depend on its input alone. It may be `async`.
   * An update takes two round trips, or one when the value stays as it is;
   * {@link Space.add} and {@link Space.insert} do theirs in one.
   */
  async update<K, V, R extends V | undefined | Deletion>(
    map: TypedMap<K, V>,
    key: K,
    change: (held: V | undefined) => R | Promise<R>,
  ): Promise<Kept<R>> {
    const place = map.key(key);
    return retried(async () => {
      const look = await answered(this.#native.look(place));
      const held = look.held() ?? undefined;
      const changed = await change(held && map.value.fromBytes(plain(held)));
      if (changed === undefined && held !== undefined) {
        throw new TypeError(FORGOTTEN);
      }
      const value = kept(changed);
      const next = value === undefined ? undefined : map.value.toBytes(value as V);
      if (alike(held, next)) {
        return value;
      }
      const { frame } =
        value === undefined ? new Batch().delete(map, key) : new Batch().put(map, key, value as V);
      try {
        await this.#calls.answer((id) => look.write(id, frame));
        return value;
      } catch (error) {
        if (isConflict(error)) {
          return new Outrun(error);
        }
        throw error;
      }
    });
  }

  /**
   * What `run` returns, once all that it read and wrote is made as one: no
   * other write comes between, and all of its writes are made, or none.
   *
   * ```ts
   * await db.transact(async (tx) => {
   *   const [from, to] = await tx.getMany(accounts, ["alice", "bob"]);
   *   if ((from ?? 0) < 30) throw new Error("not enough");
   *   tx.put(accounts, "alice", (from ?? 0) - 30);
   *   tx.put(accounts, "bob", (to ?? 0) + 30);
   * });
   * ```
   *
   * It may read and write any keys of the space. `tx` sees what it wrote
   * itself, and others see it once `run` has returned; if `run` throws, nothing
   * is written.
   *
   * If another write changes what `run` read, `run` is called again, so it
   * should do nothing but read and write with `tx`. After many tries it fails
   * as `"conflict"`. One that fails as `"unknown-result"` may have been made or
   * not, and is not tried again.
   *
   * To change one key, {@link Space.update} is shorter; to write without
   * reading, use {@link Space.write}.
   */
  async transact<T>(run: (tx: Transaction) => T | Promise<T>): Promise<T> {
    return transact(this.#native, this.#calls, run);
  }
}

/** What {@link Space.update} leaves of what `change` returned. */
export type Kept<R> = R extends Deletion ? undefined : R;

function kept<R>(changed: R): Kept<R> {
  return (changed === DELETE ? undefined : changed) as Kept<R>;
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
