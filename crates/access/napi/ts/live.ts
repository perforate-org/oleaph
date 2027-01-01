/** Answers that a program is given again whenever they change. */

import {
  DecodeError,
  type QueryParameter,
  QueryResult,
  type QueryValue,
  type RangeOptions,
  type Row,
  type Shape,
  type TypedMap,
} from "@oleaph/data";
import { type Ask, asks, putParameter, readColumns, row as typed, Writer } from "@oleaph/data/wire";

import type * as binding from "./binding.ts";
import type { Calls } from "./calls.ts";
import { returned } from "./error.ts";
import { Answer } from "./frame.ts";
import type { CallOptions } from "./options.ts";
import { asText, type Change, changes, type Layout, type Line, Told } from "./told.ts";
import { encodeWindow, entry, value } from "./window.ts";

/** What is asked, and how the rows that answer it are read. */
type Question<R> = {
  /** Asks it of `live`. */
  readonly ask: (live: binding.Live) => void;
  readonly layout: (head: Answer) => Layout<R>;
};

/** What a loop makes of the answers that it is told, one after another. */
type Shown<T> = (answers: ReadonlyArray<Told<unknown>>) => T;

/** What the questions of one client are asked through. */
type Through = {
  readonly calls: Calls;
  /** What questions are asked of: none yet. */
  readonly begin: () => binding.Live;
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
  readonly #questions: ReadonlyArray<Question<unknown>>;
  readonly #shown: () => Shown<T>;
  readonly #options: CallOptions;

  /** @internal */
  constructor(
    through: Through,
    questions: ReadonlyArray<Question<unknown>>,
    shown: () => Shown<T>,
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
    const shown = this.#shown();
    let answers: ReadonlyArray<Told<unknown>> = [];
    try {
      while (true) {
        const changed = await calls.read((id) => live.next(id), this.#options);
        const next = [...answers];
        while (changed.more) {
          const place = changed.unsigned();
          const { layout } = this.#questions[place] as Question<unknown>;
          next[place] = Told.next(new Answer(changed.bytes()), layout, answers[place]);
        }
        // They are told again as they were when another node goes on.
        if (answers.length === 0 || next.some((answer, place) => answer !== answers[place])) {
          answers = next;
          yield shown(answers);
        }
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
    const shown = () => {
      const each = parts.map(({ live, from, until }) => ({ shown: live.#shown(), from, until }));
      return (answers: ReadonlyArray<Told<unknown>>) =>
        each.map(({ shown, from, until }) => shown(answers.slice(from, until))) as unknown as T;
    };
    return new Live(
      through,
      lives.flatMap((live) => live.#questions),
      shown,
      signals.length === 0 ? {} : { signal: AbortSignal.any(signals) },
    );
  }
}

/** An answer with what is another in it than in the one that the loop was told before. */
export type Changed<T> = {
  /** All of its rows, in their order. */
  readonly rows: readonly T[];
  /**
   * What became of them since: every row is added at first, and nothing is
   * here when rows only changed places.
   */
  readonly changes: ReadonlyArray<Change<T>>;
};

/** Asks one question, whose rows are read as `R` and shown as `T` each. */
type Asking<R, T> = {
  readonly through: Through;
  readonly question: Question<R>;
  readonly options: CallOptions;
  readonly shown: (row: R) => T;
};

/** The one answer that `make` shows: the same object until it is another. */
function one<R, A>(make: () => (told: Told<R>) => A): () => Shown<A> {
  return () => {
    const makes = make();
    let last: { readonly told: Told<R>; readonly answer: A } | undefined;
    return ([answer]) => {
      const told = answer as Told<R>;
      if (last === undefined || last.told !== told) last = { told, answer: makes(told) };
      return last.answer;
    };
  };
}

/** What `make` makes of each row: the same object as long as the row is the same. */
function each<R, T>(make: (row: R) => T): (line: Line<R>) => T {
  const made = new WeakMap<Line<R>, { readonly row: T }>();
  return (line) => {
    const before = made.get(line);
    if (before !== undefined) return before.row;
    const row = make(line.row);
    made.set(line, { row });
    return row;
  };
}

/** What `asking` asks, with what changed; `key` says by what of a row it is the same one. */
function following<R, T>(
  { through, question, options, shown }: Asking<R, T>,
  key?: (told: Told<R>) => (row: R) => string,
): Live<Changed<T>> {
  const begin = (): Shown<Changed<T>> => {
    const row = each(shown);
    let last: { readonly told: Told<R>; readonly rows: readonly T[] } | undefined;
    return ([answer]) => {
      const told = answer as Told<R>;
      const before = last?.told.lines ?? [];
      if (last?.told !== told) last = { told, rows: told.lines.map(row) };
      const became = changes(before, told.lines, key?.(told)).map(
        (change): Change<T> =>
          change.type === "modified"
            ? { ...change, row: row(change.row), before: row(change.before) }
            : { ...change, row: row(change.row) },
      );
      return { rows: last.rows, changes: became };
    };
  };
  return new Live(through, [question as Question<unknown>], begin, options);
}

/** The rows that answer a query, told again whenever they change, as {@link Live}. */
export class LiveRows<T, A = readonly T[]> extends Live<A> {
  readonly #asking: Asking<QueryResult["rows"][number], T>;

  /** @internal */
  constructor(
    asking: Asking<QueryResult["rows"][number], T>,
    made: (names: readonly string[], rows: T[]) => A,
  ) {
    const { through, question, options, shown } = asking;
    const begin = () => {
      const row = each(shown);
      return ({ layout, lines }: Told<QueryResult["rows"][number]>) =>
        made(layout.names, lines.map(row));
    };
    super(through, [question as Question<unknown>], one(begin), options);
    this.#asking = asking;
  }

  /**
   * The same, and what became of each row since the loop was told last:
   *
   * ```ts
   * const open = db.live.gql("MATCH (o:Order {open: true}) RETURN o.id AS id, o.item AS item");
   * for await (const { rows, changes } of open.changes("id")) {
   *   for (const { type, row } of changes) {
   *     if (type === "removed") hide(row.id);
   *     else show(row); // "added", or "modified": what it was is `before`
   *   }
   * }
   * ```
   *
   * `key` names the columns that say which row is the same one as before.
   * Without any, a row with another value is another row: one that is removed,
   * and one that is added. A loop that is slow is told what became of the rows
   * since it was told last, not each step between.
   */
  changes(...key: ReadonlyArray<keyof T & string>): Live<Changed<T>> {
    if (key.length === 0) return following(this.#asking);
    const frame = new Writer();
    return following(this.#asking, ({ layout: { names } }) => {
      const lacks = key.find((name) => !names.includes(name));
      if (lacks !== undefined) throw new DecodeError(`there is no ${lacks}`);
      return (row) => {
        key.forEach((name) => putParameter(frame, row[name] as QueryValue));
        const text = asText(frame.frame);
        frame.clear();
        return text;
      };
    });
  }

  /** @internal */
  protected typed<const S extends Shape>(shape: S): LiveRows<Row<S>> {
    const asking = { ...this.#asking, shown: (row: QueryResult["rows"][number]) => typed(shape, row) };
    return new LiveRows(asking, (_names, rows) => rows);
  }
}

/** The result of a query, told again whenever it changes, as {@link Live}. */
export class LiveResult extends LiveRows<QueryResult["rows"][number], QueryResult> {
  /** @internal */
  constructor(asking: Omit<Asking<QueryResult["rows"][number], unknown>, "shown">) {
    super({ ...asking, shown: (row) => row }, (names, rows) => new QueryResult(names, rows));
  }

  /** Its rows with the columns that `shape` names, checked and typed as {@link QueryResult.as} does. */
  as<const S extends Shape>(shape: S): LiveRows<Row<S>> {
    return this.typed(shape);
  }
}

/** The entries of a range of a map, told again whenever they change, as {@link Live}. */
export class LiveRange<K, V> extends Live<Array<[K, V]>> {
  readonly #asking: Asking<[K, V], [K, V]>;
  readonly #map: TypedMap<K, V>;

  /** @internal */
  constructor(asking: Asking<[K, V], [K, V]>, map: TypedMap<K, V>) {
    const { through, question, options } = asking;
    const begin = () => (told: Told<[K, V]>) => told.lines.map(({ row }) => row);
    super(through, [question as Question<unknown>], one(begin), options);
    this.#asking = asking;
    this.#map = map;
  }

  /**
   * The same, and what became of each entry since the loop was told last, as
   * {@link LiveRows.changes} has it: a row is an entry, `[key, value]`, and one
   * whose value is another was modified.
   */
  changes(): Live<Changed<[K, V]>> {
    return following(this.#asking, () => ([key]) => asText(this.#map.key(key)));
  }
}

/** Queries of a space's graph that are followed, as `Space.live`. */
export class LiveView {
  /** @internal */
  protected readonly through: Through;
  readonly #graph: binding.Graph;

  /** @internal */
  constructor(calls: Calls, graph: binding.Graph) {
    this.through = { calls, begin: () => graph.live() };
    this.#graph = graph;
  }

  /** What the graph answers `query`, as {@link Space.gql} does, each time that changes. */
  gql(
    query: string,
    parameters: Readonly<Record<string, QueryParameter>> = {},
    options: CallOptions = {},
  ): LiveResult {
    return this.#query(asks.gql(query, parameters), options);
  }

  /** What the graph answers `query`, as {@link Space.sql} does, each time that changes. */
  sql(
    query: string,
    parameters: readonly QueryParameter[] = [],
    options: CallOptions = {},
  ): LiveResult {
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

  #query({ frame }: Ask<QueryResult>, options: CallOptions): LiveResult {
    const question = {
      ask: (live: binding.Live) => live.query(this.#graph, frame),
      layout: readColumns,
    };
    return new LiveResult({ through: this.through, question, options });
  }
}

/** Rows that have no columns, each as `row` reads it. */
const plain =
  <R>(row: (read: Answer) => R) =>
  (): Layout<R> => ({ names: [], row });

/** What a space holds, followed: its maps too. */
export class LiveSpace extends LiveView {
  readonly #space: binding.Space;

  /** @internal */
  constructor(calls: Calls, space: binding.Space) {
    super(calls, space.graph());
    this.#space = space;
  }

  /** The value `key` of `map` holds, or `undefined`, each time that changes. */
  get<K, V>(map: TypedMap<K, V>, key: K, options: CallOptions = {}): Live<V | undefined> {
    return this.#values(map, [key], ([value]) => value, options);
  }

  /** The values `keys` of `map` hold, in their order, each time one changes. */
  getMany<K, V>(
    map: TypedMap<K, V>,
    keys: readonly K[],
    options: CallOptions = {},
  ): Live<Array<V | undefined>> {
    return this.#values(map, keys, (values) => values, options);
  }

  #values<K, V, A>(
    map: TypedMap<K, V>,
    keys: readonly K[],
    shown: (values: Array<V | undefined>) => A,
    options: CallOptions,
  ): Live<A> {
    const { frame } = keys.reduce((asked, key) => asked.bytes(map.key(key)), new Writer());
    const question = {
      ask: (live: binding.Live) => live.getMany(this.#space, frame),
      layout: plain((read) => value(map, read)),
    };
    const begin = () => (told: Told<V | undefined>) => shown(told.lines.map(({ row }) => row));
    return new Live(this.through, [question], one(begin), options);
  }

  /**
   * The entries of `map` that `options` ask for, as {@link Space.range} reads
   * them, each time one changes, comes or goes.
   */
  range<K, V>(map: TypedMap<K, V>, options: RangeOptions<K> & CallOptions = {}): LiveRange<K, V> {
    const asked = encodeWindow(map, options);
    const question = {
      ask: (live: binding.Live) => {
        // Nothing can lie in no window, as of no keys.
        if (asked === undefined) live.getMany(this.#space, new Uint8Array());
        else live.range(this.#space, asked);
      },
      layout: plain((read) => entry(map, read)),
    };
    const shown = (row: [K, V]) => row;
    return new LiveRange({ through: this.through, question, options, shown }, map);
  }
}
