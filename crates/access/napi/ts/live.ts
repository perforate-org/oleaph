/** Answers that a program is given again whenever they change. */

import type { QueryParameter, QueryResult, RangeOptions, TypedMap } from "@oleaph/data";
import { type Ask, asks, type Reader, Writer } from "@oleaph/data/wire";

import type * as native from "../native/binding.cjs";
import type { Calls } from "./calls.ts";
import { returned } from "./error.ts";
import { Answer } from "./frame.ts";
import type { CallOptions } from "./options.ts";
import { encodeWindow, entries } from "./window.ts";

/** What is asked, and how what answers it is read. */
type Question = {
  /** Asks it of `live`. */
  readonly ask: (live: native.Live) => void;
  readonly read: (answer: Reader) => unknown;
};

/** What the questions of one client are asked through. */
type Through = {
  readonly calls: Calls;
  /** What questions are asked of: none yet. */
  readonly begin: () => native.Live;
};

/**
 * An answer that is told again whenever it changes: a loop over it goes on until
 * the program leaves it.
 *
 * ```ts
 * for await (const { rows } of db.live.gql("MATCH (o:Order) RETURN o.item AS item")) {
 *   show(rows); // first as it is now, then each time it is another
 * }
 * ```
 *
 * No change is missed: the shards tell of it. A loop that takes longer than
 * the changes do gets the newest answer next, not each one between, and one that
 * comes to the same as before is not told. While no node can be reached, the
 * loop waits. It fails when the question itself does, as a query that is not
 * valid, and as `"closed"` once the cluster is closed.
 *
 * `break` ends it. So does the `signal` it was made with, also while it waits.
 */
export class Live<T> implements AsyncIterable<T> {
  readonly #through: Through;
  readonly #questions: readonly Question[];
  readonly #shown: (answers: readonly unknown[]) => T;
  readonly #options: CallOptions;

  /** @internal */
  constructor(
    through: Through,
    questions: readonly Question[],
    shown: (answers: readonly unknown[]) => T,
    options: CallOptions,
  ) {
    this.#through = through;
    this.#questions = questions;
    this.#shown = shown;
    this.#options = options;
  }

  async *[Symbol.asyncIterator](): AsyncGenerator<T, void> {
    const { calls, begin } = this.#through;
    const live = returned(() => {
      const begun = begin();
      this.#questions.forEach(({ ask }) => ask(begun));
      return begun;
    });
    const answers: unknown[] = [];
    try {
      while (true) {
        const changed = await calls.read((id) => live.next(id), this.#options);
        while (changed.more) {
          const place = changed.unsigned();
          answers[place] = this.#questions[place]?.read(new Answer(changed.bytes()));
        }
        yield this.#shown(answers);
      }
    } finally {
      live.close();
    }
  }

  /** @internal Those of `lives` as one, told together. */
  static together<T extends readonly unknown[]>(
    through: Through,
    lives: { readonly [I in keyof T]: Live<T[I]> },
    options: CallOptions,
  ): Live<T> {
    let start = 0;
    const parts = lives.map((live) => {
      const from = start;
      start += live.#questions.length;
      return { live, from, until: start };
    });
    const signals = [options, ...lives.map((live) => live.#options)].flatMap(
      ({ signal }) => signal ?? [],
    );
    // What did not change is the same object as before.
    const shown = (answers: readonly unknown[]) =>
      parts.map(({ live, from, until }) => live.#shown(answers.slice(from, until)));
    return new Live(
      through,
      lives.flatMap((live) => live.#questions),
      (answers) => shown(answers) as unknown as T,
      signals.length === 0 ? {} : { signal: AbortSignal.any(signals) },
    );
  }
}

/** Queries of a space's graph that are followed, as `Space.live`. */
export class LiveView {
  /** @internal */
  protected readonly through: Through;
  readonly #graph: native.Graph;

  /** @internal */
  constructor(calls: Calls, graph: native.Graph) {
    this.through = { calls, begin: () => graph.live() };
    this.#graph = graph;
  }

  /** What the graph answers `query`, as {@link Space.gql} does, each time that changes. */
  gql(
    query: string,
    parameters: Readonly<Record<string, QueryParameter>> = {},
    options: CallOptions = {},
  ): Live<QueryResult> {
    return this.#query(asks.gql(query, parameters), options);
  }

  /** What the graph answers `query`, as {@link Space.sql} does, each time that changes. */
  sql(
    query: string,
    parameters: readonly QueryParameter[] = [],
    options: CallOptions = {},
  ): Live<QueryResult> {
    return this.#query(asks.sql(query, parameters), options);
  }

  /**
   * The answers to several questions, told together whenever any of them
   * changes, all of them as of one moment:
   *
   * ```ts
   * const both = db.live.all([db.live.get(rooms, id), db.live.range(messages, { prefix: [id] })]);
   * for await (const [room, said] of both) {
   *   show(room, said); // never a message of a room that is not there yet
   * }
   * ```
   *
   * They may be of several spaces, and of several users
   * ({@link Space.forUser}). An answer that did not change is the same object as
   * before.
   */
  all<const T extends readonly [unknown, ...unknown[]]>(
    lives: { readonly [I in keyof T]: Live<T[I]> },
    options: CallOptions = {},
  ): Live<T> {
    return Live.together(this.through, lives, options);
  }

  #query<T>({ frame, read }: Ask<T>, options: CallOptions): Live<T> {
    return this.follow((live) => live.query(this.#graph, frame), read, options);
  }

  /** @internal */
  protected follow<T>(
    ask: Question["ask"],
    read: (answer: Answer) => T,
    options: CallOptions,
  ): Live<T> {
    const question = { ask, read: read as Question["read"] };
    return new Live(this.through, [question], ([answer]) => answer as T, options);
  }
}

/** What a space holds, followed: its maps too. */
export class LiveSpace extends LiveView {
  readonly #space: native.Space;

  /** @internal */
  constructor(calls: Calls, space: native.Space) {
    super(calls, space.graph());
    this.#space = space;
  }

  /** The value `key` of `map` holds, or `undefined`, each time that changes. */
  get<K, V>(map: TypedMap<K, V>, key: K, options: CallOptions = {}): Live<V | undefined> {
    const { frame } = new Writer().bytes(map.key(key));
    return this.follow(
      (live) => live.getMany(this.#space, frame),
      (read) => value(map, read),
      options,
    );
  }

  /** The values `keys` of `map` hold, in their order, each time one changes. */
  getMany<K, V>(
    map: TypedMap<K, V>,
    keys: readonly K[],
    options: CallOptions = {},
  ): Live<Array<V | undefined>> {
    const { frame } = keys.reduce((asked, key) => asked.bytes(map.key(key)), new Writer());
    return this.follow(
      (live) => live.getMany(this.#space, frame),
      (read) => keys.map(() => value(map, read)),
      options,
    );
  }

  /**
   * The entries of `map` that `options` ask for, as {@link Space.range} reads
   * them, each time one changes, comes or goes.
   */
  range<K, V>(
    map: TypedMap<K, V>,
    options: RangeOptions<K> & CallOptions = {},
  ): Live<Array<[K, V]>> {
    const asked = encodeWindow(map, options);
    if (asked === undefined) {
      // Nothing can lie in it, as of no keys.
      return this.follow((live) => live.getMany(this.#space, new Uint8Array()), () => [], options);
    }
    return this.follow(
      (live) => live.range(this.#space, asked),
      (read) => [...entries(map, read)],
      options,
    );
  }
}

function value<K, V>(map: TypedMap<K, V>, read: Answer): V | undefined {
  const held = read.held();
  return held === undefined ? undefined : map.value.fromBytes(held);
}
