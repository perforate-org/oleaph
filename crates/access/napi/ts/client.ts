/** A cluster joined, and typed reads and writes of its namespaces. */

import type { Bounds, Map } from "@oleaph/data";
import { setTimeout as pause } from "node:timers/promises";

import * as native from "../native/binding.cjs";
import { Guarded, type Batch } from "./batch.ts";
import { Calls } from "./calls.ts";
import type { Change } from "./change.ts";
import { answered, OleaphError, returned } from "./error.ts";
import { type Reader, Writer } from "./frame.ts";
import { Graph } from "./graph.ts";
import { type Answer, putGql, putSql, readAnswer } from "./query.ts";
import type { Parameter } from "./query/value.ts";

/** How a client enters a cluster. */
export type Entry = {
  /**
   * The directory the client keeps its secret in, made when there is none:
   * the nodes let it in by the key {@link clientKey} gives.
   */
  dir: string;
  /** The nodes it asks first where the shards are: `<id>=<addr>,<key>`. */
  peers?: readonly string[];
  /**
   * Files of the charters it believes, of Byzantine fault tolerant
   * namespaces or of the global registry that names them.
   */
  charters?: readonly string[];
};

/**
 * The public key of the client whose secret is in `dir`, made when there
 * is none, for a node's `--client`.
 */
export function clientKey(dir: string): string {
  return returned(() => native.clientKey(dir));
}

/** Joins the cluster `entry` leads to. */
export async function connect(entry: Entry): Promise<Cluster> {
  const { dir, peers = [], charters = [] } = entry;
  const calls = new Calls();
  const joined = native.connect(dir, [...peers], [...charters], calls.take);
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
 * How many times a change is tried before it gives up as `"contended"`,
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
  graph(): Graph {
    return new Graph(this.#native, this.#calls);
  }

  /**
   * What the namespace's graph answers `query`, in GQL (ISO/IEC 39075),
   * whose parameters `$name` are the values of `parameters`:
   *
   * ```ts
   * const query = "MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name";
   * const answer = await db.gql(query, { age: 30 });
   * answer.as({ name: types.text }); // [{ name: "Alice" }, ...]
   * ```
   *
   * It sees the graph as of one moment, whichever shards hold it. One that
   * changes the graph (`INSERT`, `MERGE`, `SET`, `REMOVE`, `DELETE`) makes all
   * its changes at one moment, or none. Give what comes from outside as a
   * parameter, never as a part of `query`. A query that is not valid or not
   * supported fails as `"invalid"`, and one that fails over the values it
   * finds as `"faulted"`.
   */
  async gql(query: string, parameters: Readonly<Record<string, Parameter>> = {}): Promise<Answer> {
    return this.#query(putGql(query, parameters));
  }

  /**
   * What the namespace's graph answers `query`, in SQL, whose parameters
   * `$1`, `$2`, … are `parameters` in their order:
   *
   * ```ts
   * const answer = await db.sql("SELECT name FROM person WHERE age > $1", [30]);
   * ```
   *
   * Each label is a table: one of nodes has their properties as its columns,
   * and one of edges has `id`, `src` and `dst` too. It answers, changes the
   * graph and fails as {@link Namespace.gql} does.
   */
  async sql(query: string, parameters: readonly Parameter[] = []): Promise<Answer> {
    return this.#query(putSql(query, parameters));
  }

  /** What the query that `asked` lays out answers. */
  async #query({ frame }: Writer): Promise<Answer> {
    return readAnswer(await this.#read((id) => this.#native.query(id, frame)));
  }

  /** The value `key` of `map` holds: one round trip. */
  async get<K, V>(map: Map<K, V>, key: K): Promise<V | undefined> {
    const held = await this.#calls.answer((id) => this.#native.get(id, map.key(key)));
    return held === undefined ? undefined : map.value.fromBytes(held);
  }

  /**
   * The values `keys` of `map` hold, in their order: one round trip to each
   * shard they lie on, read at one version of it.
   */
  async getAll<K, V>(map: Map<K, V>, keys: readonly K[]): Promise<Array<V | undefined>> {
    const asked = keys.reduce((frame, key) => frame.bytes(map.key(key)), new Writer());
    const read = await this.#read((id) => this.#native.getAll(id, asked.frame));
    return keys.map(() => {
      const held = read.held();
      return held === undefined ? undefined : map.value.fromBytes(held);
    });
  }

  /**
   * The entries of `map` within `bounds`, in key order, read at one version
   * of the shard that holds them: one round trip, and one more to each
   * further shard they lie on. For more entries than fit in memory, see
   * {@link Namespace.entries}.
   */
  async range<K, V>(map: Map<K, V>, bounds: Bounds<K> = {}): Promise<Array<[K, V]>> {
    const range = map.range(bounds);
    if (range === undefined) {
      return [];
    }
    const { start, end } = range;
    return [...typed(map, await this.#read((id) => this.#native.range(id, start, end)))];
  }

  /**
   * The entries of `map` within `bounds`, in key order, read a page of
   * about a megabyte at a time as they are taken. Each page is read at a
   * version of its own, so a write meanwhile may show in a later page.
   */
  async *entries<K, V>(map: Map<K, V>, bounds: Bounds<K> = {}): AsyncGenerator<[K, V], void> {
    const range = map.range(bounds);
    let next = range?.start;
    while (next !== undefined) {
      const start = next;
      const page = await this.#read((id) => this.#native.page(id, start, range?.end));
      next = page.held();
      yield* typed(map, page);
    }
  }

  /**
   * Applies `batch`, all of it or none: one round trip when one shard holds
   * its keys, one transaction across the shards otherwise.
   */
  async write(batch: Batch): Promise<void> {
    await this.#calls.answer((id) => this.#native.write(id, batch.frame));
  }

  /**
   * Applies `guarded` as its shard applies it, all of it or, when a
   * condition does not hold, none: one round trip.
   */
  async run(guarded: Guarded): Promise<void> {
    await this.#calls.answer((id) => this.#native.run(id, guarded.frame));
  }

  /**
   * Reads `key` of `map`, lets `decide` say what to do with its value, and
   * does it unless another write to the key came between; then tries again
   * on the new value. What `decide` answered on the try that stood.
   *
   * Two round trips a try: one to read, one to write. A decision the shard
   * can make itself, as adding to a counter within bounds or writing only
   * an absent key, takes one as a {@link Guarded} batch. `decide` may take
   * its time and may run several times, so it should depend on its input
   * alone.
   */
  async change<K, V, T>(
    map: Map<K, V>,
    key: K,
    decide: (held: V | undefined) => Change<V, T> | Promise<Change<V, T>>,
  ): Promise<T> {
    const place = map.key(key);
    let rest = FIRST_PAUSE;
    for (let tried = 1; ; tried += 1) {
      const look = await answered(this.#native.look(place));
      const held = look.held();
      const change = await decide(
        held == null ? undefined : map.value.fromBytes(plain(held)),
      );
      if (change.kind === "keep") {
        return change.answer;
      }
      const write =
        change.kind === "put"
          ? new Guarded().put(map, key, change.value)
          : new Guarded().remove(map, key);
      try {
        await this.#calls.answer((id) => look.run(id, write.frame));
        return change.answer;
      } catch (error) {
        if (!(error instanceof OleaphError && error.code === "outdated")) {
          throw error;
        }
        if (tried === TRIES) {
          throw new OleaphError("contended", "other writes came first", { cause: error });
        }
      }
      await pause(rest);
      rest = Math.min(rest * 2, MOST_PAUSE);
    }
  }
}

/** `bytes` as a plain array, whose `slice` copies as a `Buffer`'s does not. */
function plain(bytes: Uint8Array): Uint8Array {
  return new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length);
}

/** The entries of `map` that `frame` holds. */
function* typed<K, V>(map: Map<K, V>, frame: Reader): Generator<[K, V], void> {
  while (frame.more) {
    yield [map.readKey(frame.bytes()), map.value.fromBytes(frame.bytes())];
  }
}
