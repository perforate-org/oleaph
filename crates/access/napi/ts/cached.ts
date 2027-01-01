/** Reads that are answered from copies kept in the program. */

import type { TypedMap } from "@oleaph/data";
import { Writer } from "@oleaph/data/wire";

import type * as native from "../native/binding.cjs";
import { Answer } from "./frame.ts";
import type { CallOptions } from "./options.ts";
import type { Traced } from "./trace.ts";
import { value } from "./window.ts";

/**
 * Reads of a space's maps, as {@link Space} has them, that keep a copy of what
 * they read: the next that asks for the same key gets it in microseconds, and
 * no node is asked.
 *
 * ```ts
 * const settings = await db.cached.get(tenants, tenantId);
 * ```
 *
 * A copy goes as soon as the shard tells that somebody wrote the key. Word of
 * that takes about as long as an answer does, so for that moment a read may
 * still get the value before. While a shard cannot be reached, its copies are
 * good for 20 seconds. What this program wrote through the same cluster, it
 * reads at once.
 *
 * So it is for what is read far more often than it is written, where a value
 * from just before will do. To read and then write by what was read, use
 * {@link Space.update} or {@link Space.transact}.
 *
 * The copies of a cluster share the `cacheBytes` that it was joined with. Where
 * those do not do, the copies go that are used the least for their size.
 */
export class CachedSpace {
  readonly #calls: Traced;
  readonly #space: native.Space;

  /** @internal */
  constructor(calls: Traced, space: native.Space) {
    this.#calls = calls;
    this.#space = space;
  }

  /** The value `key` of `map` holds, or `undefined` if it holds none. */
  async get<K, V>(
    map: TypedMap<K, V>,
    key: K,
    options: CallOptions = {},
  ): Promise<V | undefined> {
    const read = await this.#read("get", map, [key], options);
    return value(map, read);
  }

  /**
   * The values `keys` of `map` hold, in their order. Those of which there is no
   * copy are read one by one, all at once.
   */
  async getMany<K, V>(
    map: TypedMap<K, V>,
    keys: readonly K[],
    options: CallOptions = {},
  ): Promise<Array<V | undefined>> {
    const read = await this.#read("getMany", map, keys, options);
    return keys.map(() => value(map, read));
  }

  async #read<K, V>(
    operation: string,
    map: TypedMap<K, V>,
    keys: readonly K[],
    options: CallOptions,
  ): Promise<Answer> {
    options.signal?.throwIfAborted();
    const { frame } = keys.reduce((asked, key) => asked.bytes(map.key(key)), new Writer());
    const copies = this.#space.copies(frame);
    if (copies !== null) {
      return new Answer(copies);
    }
    return this.#calls.read({ operation, map }, (id) => this.#space.cached(id, frame), options);
  }
}
