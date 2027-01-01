/** Reads and writes of any keys of a space, made as one. */

import type { QueryParameter, QueryResult, RangeOptions, TypedMap } from "@oleaph/data";
import { type Ask, asks, Writer } from "@oleaph/data/wire";

import type * as binding from "./binding.ts";
import { isConflict, Outrun, retried } from "./again.ts";
import { Batch, type PutOptions } from "./batch.ts";
import type { OleaphError } from "./error.ts";
import { returned } from "./error.ts";
import type { Answer } from "./frame.ts";
import { GraphChanges } from "./graph.ts";
import type { CallOptions } from "./options.ts";
import type { Call, Traced } from "./trace.ts";
import { encodeWindow, entries } from "./window.ts";

const COMMIT: Call = { operation: "commit" };

/** Keys to read in one call, which goes once the code that asks awaits. */
type Gets = { readonly keys: Writer; readonly read: Promise<Answer> };

/**
 * What the function given to `Space.transact` reads and writes with, until it
 * returns.
 */
export class Transaction {
  readonly #space: binding.Space;
  readonly #calls: Traced;
  readonly #options: CallOptions;
  /** Begun by the first read. */
  #begun: binding.Transaction | undefined;
  /** What was written since the last call: it goes with the next. */
  #writes = new Batch();
  #gets: Gets | undefined;
  #conflict: OleaphError | undefined;
  #ended = false;

  /** @internal */
  constructor(space: binding.Space, calls: Traced, options: CallOptions) {
    this.#space = space;
    this.#calls = calls;
    this.#options = options;
  }

  /**
   * The value `key` of `map` holds, or `undefined` if it holds none. Reads
   * asked for together, as by `Promise.all`, take one round trip.
   */
  async get<K, V>(map: TypedMap<K, V>, key: K): Promise<V | undefined> {
    const [value] = await this.getMany(map, [key]);
    return value;
  }

  /** The values `keys` of `map` hold, in their order. */
  async getMany<K, V>(map: TypedMap<K, V>, keys: readonly K[]): Promise<Array<V | undefined>> {
    this.#check();
    const places = keys.map((key) => map.key(key));
    this.#gets ??= this.#gather();
    const { keys: asked, read } = this.#gets;
    for (const place of places) {
      asked.bytes(place);
    }
    // Those who wait for one answer go on in the order they asked in.
    const answer = await read;
    return places.map(() => {
      const held = answer.held();
      return held === undefined ? undefined : map.value.fromBytes(held);
    });
  }

  /**
   * The entries of `map` that `options` ask for, in key order, as `Space.range`
   * reads them. A key that another adds among them meanwhile counts as a change
   * of what was read.
   */
  async range<K, V>(map: TypedMap<K, V>, options: RangeOptions<K> = {}): Promise<Array<[K, V]>> {
    this.#check();
    const asked = encodeWindow(map, options);
    if (asked === undefined) {
      return [];
    }
    const read = await this.#call(
      { operation: "range", map },
      (begun, id, writes) => begun.range(id, writes, asked),
    );
    return [...entries(map, read)];
  }

  /**
   * Sets `key` of `map` to `value` when the transaction commits. `expiresIn` of
   * `options` counts from then.
   */
  put<K, V>(map: TypedMap<K, V>, key: K, value: V, options: PutOptions = {}): void {
    this.#check();
    this.#writes.put(map, key, value, options);
    this.#gets = undefined;
  }

  /** Deletes `key` of `map` when the transaction commits, if it holds anything. */
  delete<K, V>(map: TypedMap<K, V>, key: K): void {
    this.#check();
    this.#writes.delete(map, key);
    this.#gets = undefined;
  }

  /**
   * The space's graph, as {@link Space.graph}, with what the transaction changed
   * in it. A change that fails, as one that a constraint forbids, does nothing,
   * and the transaction may go on. A node of more than 16,384 edges is too large
   * to remove or to make one with another here.
   *
   * ```ts
   * await db.transact(async (tx) => {
   *   const id = await tx.graph.addNode({ labels: ["Order"] });
   *   tx.put(orders, id, order);
   * });
   * ```
   */
  readonly graph: GraphChanges = new TransactionGraph((ask, options) => this.#ask(ask, options));

  /** What the graph answers `query`, as {@link Space.gql} does. */
  gql(
    query: string,
    parameters: Readonly<Record<string, QueryParameter>> = {},
  ): Promise<QueryResult> {
    return this.#ask(asks.gql(query, parameters), {});
  }

  /** The same in SQL, as {@link Space.sql} has it. */
  sql(query: string, parameters: readonly QueryParameter[] = []): Promise<QueryResult> {
    return this.#ask(asks.sql(query, parameters), {});
  }

  /** What `ask` is answered of the graph. */
  async #ask<T>({ frame, read }: Ask<T>, options: CallOptions): Promise<T> {
    this.#check();
    const call = { operation: asks.operation(frame), frame };
    return read(await this.#call(call, (begun, id, writes) => begun.query(id, writes, frame), options));
  }

  #check(): void {
    if (this.#ended) {
      throw new TypeError("the transaction has ended: await all that it reads before you return");
    }
  }

  /** A read of the keys that are asked for before the code awaits. */
  #gather(): Gets {
    const keys = new Writer();
    const read = this.#call({ operation: "getMany" }, (begun, id, writes) => {
      if (this.#gets?.keys === keys) {
        this.#gets = undefined;
      }
      begun.getMany(id, writes, keys.frame);
    });
    return { keys, read };
  }

  /** What `act` is answered. Calls go in the order they are made in. */
  async #call(
    call: Call,
    act: (begun: binding.Transaction, id: number, writes: Uint8Array) => void,
    options: CallOptions = {},
  ): Promise<Answer> {
    const writes = this.#writes.frame;
    this.#writes = new Batch();
    this.#gets = undefined;
    await undefined;
    try {
      this.#begun ??= returned(() => this.#space.transact());
      const begun = this.#begun;
      return await this.#calls.read(call, (id) => act(begun, id, writes), this.#both(options));
    } catch (error) {
      if (isConflict(error)) {
        this.#conflict ??= error;
      }
      throw error;
    }
  }

  /** What stops a call with `options`: what stops the transaction does too. */
  #both(options: CallOptions): CallOptions {
    const signals = [options.signal, this.#options.signal].filter((signal) => signal !== undefined);
    return { signal: signals.length > 1 ? AbortSignal.any(signals) : signals[0] };
  }

  /**
   * Makes the writes, if what was read still stands.
   *
   * @internal
   */
  async commit(): Promise<void> {
    this.#ended = true;
    if (this.#conflict !== undefined) {
      throw this.#conflict;
    }
    if (this.#begun !== undefined) {
      await this.#call(COMMIT, (begun, id, writes) => begun.commit(id, writes));
    } else if (this.#writes.size > 0) {
      const { frame } = this.#writes;
      await this.#calls.answer(COMMIT, (id) => this.#space.write(id, frame), this.#options);
    }
  }

  /**
   * Lets go of what it held.
   *
   * @internal
   */
  end(): void {
    this.#ended = true;
    this.#begun?.close?.();
  }

  /**
   * Why what failed in the transaction means nothing, if it does: what it read
   * did not stand at one moment, or does no more.
   *
   * @internal
   */
  async outrun(): Promise<OleaphError | undefined> {
    const committed = this.#ended;
    this.#ended = true;
    if (this.#conflict === undefined && this.#begun !== undefined && !committed) {
      await this.#call({ operation: "verify" }, (begun, id) => begun.verify(id)).catch(() => {});
    }
    return this.#conflict;
  }
}

/** The graph as a transaction changed it. */
class TransactionGraph extends GraphChanges {
  /** @internal */
  protected override readonly ask: <T>(ask: Ask<T>, options: CallOptions) => Promise<T>;

  constructor(ask: <T>(ask: Ask<T>, options: CallOptions) => Promise<T>) {
    super();
    this.ask = ask;
  }
}

/** What `run` returns, once what it read and wrote was made as one. */
export function transact<T>(
  space: binding.Space,
  calls: Traced,
  run: (tx: Transaction) => T | Promise<T>,
  options: CallOptions,
): Promise<T> {
  return retried(async () => {
    const tx = new Transaction(space, calls, options);
    try {
      const value = await run(tx);
      await tx.commit();
      return value;
    } catch (error) {
      const why = await tx.outrun();
      if (why === undefined) {
        throw error;
      }
      return new Outrun(why);
    } finally {
      tx.end();
    }
  });
}
