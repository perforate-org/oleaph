/** A cluster joined, and typed reads and writes of its spaces. */

import type {
  IntegerLayout,
  RangeOptions,
  TypedMap,
} from "@oleaph/data";
import { Writer } from "@oleaph/data/wire";

import * as native from "../native/binding.cjs";
import { isConflict, Outrun, retried } from "./again.ts";
import { Batch, type PutOptions, type SumLimits } from "./batch.ts";
import { CachedSpace } from "./cached.ts";
import { Calls } from "./calls.ts";
import { answered, returned } from "./error.ts";
import { SpaceView } from "./graph.ts";
import { LiveSpace } from "./live.ts";
import { type CallOptions, unlessAborted } from "./options.ts";
import { transact, type Transaction } from "./transaction.ts";
import { type Call, Traced } from "./trace.ts";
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
export type ConnectOptions = KeyOptions & CallOptions & {
  /**
   * Files of the charters it believes, of Byzantine fault tolerant
   * spaces or of the global registry that names them. With one, the URL may
   * be left out, for those spaces.
   */
  charters?: readonly string[];
  /**
   * How many bytes the copies may take that {@link Space.cached} keeps: 16 MiB
   * without it. About 1 KiB of that goes with each copy, however small it is.
   */
  cacheBytes?: number;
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
 * The principal of the user whom your program knows as `id`, for a program that
 * signs its users in itself: `GRANT` and {@link Space.forUser} go by principals.
 *
 * ```ts
 * const owner = principalOf(session.userId); // "g6dxd-…-wqg", the same each time
 * await db.gql("INSERT (:Post {title: $title, owner: $owner})", { title, owner });
 * ```
 *
 * `MSG_CALLER()` in a permission is this text. No key goes with it, so nobody
 * can sign a request as that user.
 */
export function principalOf(id: string): string {
  return native.principalOf(id);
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
  const { charters = [], cacheBytes, signal, ...holding } = options;
  const calls = new Calls();
  const joining = {
    charters: [...charters],
    ...(cacheBytes === undefined ? {} : { cache: cacheBytes }),
  };
  const joined = await unlessAborted(
    () => answered(native.connect(url, holding, joining, calls.take)),
    { signal },
    (late) => late.close(),
  );
  return new Cluster(joined, calls);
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
    calls.cluster = joined;
  }

  /** The space named `name`, or else the one that the URL names, or `default`. */
  async space(name?: string, options: CallOptions = {}): Promise<Space> {
    const found = await unlessAborted(() => answered(this.#native.space(name)), options);
    return new Space(found, new Traced(this.#calls, found.name));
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
export class Space extends SpaceView {
  readonly #native: native.Space;
  readonly #calls: Traced;

  /** @internal */
  constructor(space: native.Space, calls: Traced) {
    super(space.graph(), calls);
    this.#native = space;
    this.#calls = calls;
  }

  /**
   * The space's graph as the user `user` may see and change it, by what `GRANT`
   * gave them: a program that answers many users need not check who may do
   * what.
   *
   * ```ts
   * const mine = db.forUser(principalOf(session.userId));
   * await mine.gql("MATCH (p:Post) RETURN p.title AS title"); // those they may read
   * await db.forUser(null).gql("MATCH (p:Post) RETURN p.title AS title"); // those all may
   * ```
   *
   * `user` is a principal: the one that signed the user's request, or what
   * {@link principalOf} makes of your own id of them. `null` is someone who did
   * not sign in. The program says who it is, so it has to know.
   *
   * What the user may not see is not there, in no count and with no error. A
   * change that was not granted fails as `"rejected"`, and so does each in a
   * Byzantine fault tolerant space, where users change the graph through an
   * app. Until the space grants anything, users see all of the graph and change
   * none of it.
   *
   * It asks nothing, so make one for each request. Maps know no permissions, so
   * it has none.
   */
  forUser(user: string | null): SpaceView {
    const graph = returned(() => this.#native.graph().forUser(user));
    return new SpaceView(graph, this.#calls);
  }

  /**
   * Reads and queries whose answers are told again whenever they change:
   *
   * ```ts
   * for await (const user of db.live.get(users, "alice")) {
   *   show(user);
   * }
   * ```
   *
   * See {@link Live}.
   */
  override get live(): LiveSpace {
    return new LiveSpace(this.#calls.calls, this.#native);
  }

  /**
   * Reads that are answered from copies in the program, for what is read often
   * and seldom written:
   *
   * ```ts
   * const settings = await db.cached.get(tenants, tenantId); // the next takes microseconds
   * ```
   *
   * See {@link CachedSpace}.
   */
  get cached(): CachedSpace {
    return new CachedSpace(this.#calls, this.#native);
  }

  /** The value `key` of `map` holds, or `undefined` if it holds none. */
  async get<K, V>(
    map: TypedMap<K, V>,
    key: K,
    options: CallOptions = {},
  ): Promise<V | undefined> {
    const held = await this.#calls.answer(
      { operation: "get", map },
      (id) => this.#native.get(id, map.key(key)),
      options,
    );
    return held === undefined ? undefined : map.value.fromBytes(held);
  }

  /**
   * The values `keys` of `map` hold, in their order: one round trip to each
   * shard they lie on, read at one version of it.
   */
  async getMany<K, V>(
    map: TypedMap<K, V>,
    keys: readonly K[],
    options: CallOptions = {},
  ): Promise<Array<V | undefined>> {
    const asked = keys.reduce((frame, key) => frame.bytes(map.key(key)), new Writer());
    const read = await this.#calls.read(
      { operation: "getMany", map },
      (id) => this.#native.getMany(id, asked.frame),
      options,
    );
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
  async range<K, V>(
    map: TypedMap<K, V>,
    options: RangeOptions<K> & CallOptions = {},
  ): Promise<Array<[K, V]>> {
    const asked = encodeWindow(map, options);
    if (asked === undefined) {
      return [];
    }
    const read = await this.#calls.read(
      { operation: "range", map },
      (id) => this.#native.range(id, asked),
      options,
    );
    return [...entries(map, read)];
  }

  /**
   * The entries {@link Space.range} reads, a page of about a megabyte at
   * a time as they are taken: `for await (const [key, value] of db.scan(scores))`.
   * Each page is read at a version of its own, so a write meanwhile may show
   * in a later page.
   */
  async *scan<K, V>(
    map: TypedMap<K, V>,
    options: RangeOptions<K> & CallOptions = {},
  ): AsyncGenerator<[K, V], void> {
    let next = encodeWindow(map, options);
    while (next !== undefined) {
      const asked = next;
      const page = await this.#calls.read(
        { operation: "scan", map },
        (id) => this.#native.page(id, asked),
        options,
      );
      next = page.held();
      yield* entries(map, page);
    }
  }

  /**
   * Sets `key` of `map` to `value`, whatever it holds:
   *
   * ```ts
   * await db.put(users, "alice", { name: "Alice" });
   * await db.put(sessions, id, user, { expiresIn: 30 * 60_000 }); // half an hour
   * ```
   *
   * Once a value expires, its key holds nothing. A later `put` without
   * `expiresIn` has it last.
   */
  async put<K, V>(
    map: TypedMap<K, V>,
    key: K,
    value: V,
    options: PutOptions & CallOptions = {},
  ): Promise<void> {
    const batch = new Batch().put(map, key, value, options);
    await this.#write({ operation: "put", map }, batch, options);
  }

  /** Sets `key` of `map` to `value`, or fails as `"already-exists"` if it holds one. */
  async insert<K, V>(
    map: TypedMap<K, V>,
    key: K,
    value: V,
    options: PutOptions & CallOptions = {},
  ): Promise<void> {
    const batch = new Batch().insert(map, key, value, options);
    await this.#write({ operation: "insert", map }, batch, options);
  }

  /**
   * Adds `by` to the integer that `key` of `map` holds, or to zero if it holds
   * none, and answers the sum. It fails as `"out-of-range"` when the sum would
   * be less than `min` or more than `max` of `options`, or leave what the type of
   * the map's values holds.
   *
   * The shard adds, so adds made at once all count. The sum lives as long as the
   * integer would have.
   */
  async add<K, N extends number | bigint>(
    map: TypedMap<K, N>,
    key: K,
    by: N,
    options: SumLimits<N> & CallOptions = {},
  ): Promise<N> {
    const { frame } = new Batch().add(map, key, by, options);
    const sums = await this.#calls.read(
      { operation: "add", map },
      (id) => this.#native.write(id, frame),
      options,
    );
    const { narrow } = map.value as IntegerLayout<N>;
    return narrow(sums.signed());
  }

  /** Deletes `key` of `map`, if it holds anything. */
  async delete<K, V>(map: TypedMap<K, V>, key: K, options: CallOptions = {}): Promise<void> {
    await this.#write({ operation: "delete", map }, new Batch().delete(map, key), options);
  }

  /**
   * Applies `batch`, all of it or none: one round trip when one shard holds
   * its keys, one transaction across the shards otherwise.
   */
  async write(batch: Batch, options: CallOptions = {}): Promise<void> {
    await this.#write({ operation: "write", writes: batch.size }, batch, options);
  }

  async #write(call: Call, { frame }: Batch, options: CallOptions): Promise<void> {
    await this.#calls.answer(call, (id) => this.#native.write(id, frame), options);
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
   *
   * The new value lives as long as the one it replaces would have, or for
   * `expiresIn` of `options` from now on.
   */
  async update<K, V, R extends V | undefined | Deletion>(
    map: TypedMap<K, V>,
    key: K,
    change: (held: V | undefined) => R | Promise<R>,
    options: PutOptions & CallOptions = {},
  ): Promise<Kept<R>> {
    const place = map.key(key);
    const update = () => retried(async () => {
      const look = await answered(this.#native.look(place));
      const held = look.held() ?? undefined;
      const changed = await change(held && map.value.fromBytes(plain(held)));
      if (changed === undefined && held !== undefined) {
        throw new TypeError(FORGOTTEN);
      }
      const value = kept(changed);
      const next = value === undefined ? undefined : map.value.toBytes(value as V);
      const renews = next !== undefined && options.expiresIn !== undefined;
      if (alike(held, next) && !renews) {
        return value;
      }
      const batch = new Batch();
      if (value === undefined) {
        batch.delete(map, key);
      } else if (renews) {
        batch.put(map, key, value as V, options);
      } else {
        batch.replace(map, key, value as V);
      }
      try {
        await this.#calls.calls.answer((id) => look.write(id, batch.frame), options);
        return value;
      } catch (error) {
        if (isConflict(error)) {
          return new Outrun(error);
        }
        throw error;
      }
    });
    return this.#calls.run({ operation: "update", map }, () => unlessAborted(update, options));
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
   * It may read and write any keys of the space, and its graph, with
   * `tx.graph`, `tx.gql` and `tx.sql`. `tx` sees what it wrote itself, and
   * others see it once `run` has returned; if `run` throws, nothing is written.
   *
   * If another write changes what `run` read, `run` is called again, so it
   * should do nothing but read and write with `tx`. After many tries it fails
   * as `"conflict"`. One that fails as `"unknown-result"` may have been made or
   * not, and is not tried again.
   *
   * To change one key, {@link Space.update} is shorter; to write without
   * reading, use {@link Space.write}.
   */
  async transact<T>(
    run: (tx: Transaction) => T | Promise<T>,
    options: CallOptions = {},
  ): Promise<T> {
    const made = () => transact(this.#native, this.#calls, run, options);
    return this.#calls.run({ operation: "transact" }, () => unlessAborted(made, options));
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
