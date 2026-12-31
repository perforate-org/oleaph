/** Answers that come row by row. */

import type { QueryParameter, QueryResult, QueryValue, Row, Shape } from "@oleaph/data";
import { type Ask, asks } from "@oleaph/data/wire";

import type * as native from "../native/binding.cjs";
import { Answer } from "./frame.ts";
import type { CallOptions } from "./options.ts";
import type { Traced } from "./trace.ts";

/**
 * The rows of an answer, which come as a loop asks for them:
 *
 * ```ts
 * for await (const row of db.stream.gql("MATCH (o:Order) RETURN o.item AS item")) {
 *   file.write(`${row.item}\n`);
 * }
 * ```
 *
 * There may be more of them than fit into the memory, and than one query
 * answers otherwise. All are of one moment: that at which the loop began, and
 * another loop asks again. Some are read before the loop comes to them. Shards
 * remember a moment for a while only, though: a loop that is much slower than
 * the space changes fails as `"snapshot-expired"`.
 *
 * `break` ends it, and nothing more is read. So does the `signal` it was made
 * with.
 */
export class RowStream<T> implements AsyncIterable<T> {
  readonly #pages: () => AsyncGenerator<QueryResult, void>;
  readonly #read: (page: QueryResult) => Iterable<T>;

  /** @internal */
  constructor(
    pages: () => AsyncGenerator<QueryResult, void>,
    read: (page: QueryResult) => Iterable<T>,
  ) {
    this.#pages = pages;
    this.#read = read;
  }

  async *[Symbol.asyncIterator](): AsyncGenerator<T, void> {
    for await (const page of this.#pages()) {
      yield* this.#read(page);
    }
  }

  /** The rows with the columns that `shape` names, checked and typed as {@link QueryResult.as} does. */
  as<const S extends Shape>(shape: S): RowStream<Row<S>> {
    return new RowStream(this.#pages, (page) => page.as(shape));
  }
}

/** Queries of a space's graph whose answers come row by row, as `Space.stream`. */
export class StreamView {
  readonly #graph: native.Graph;
  readonly #calls: Traced;

  /** @internal */
  constructor(graph: native.Graph, calls: Traced) {
    this.#graph = graph;
    this.#calls = calls;
  }

  /** The rows that the graph answers `query` with, as {@link Space.gql} does. It changes nothing. */
  gql(
    query: string,
    parameters: Readonly<Record<string, QueryParameter>> = {},
    options: CallOptions = {},
  ): RowStream<{ readonly [column: string]: QueryValue }> {
    return this.#rows(asks.gql(query, parameters), options);
  }

  /** The rows that the graph answers `query` with, as {@link Space.sql} does. It changes nothing. */
  sql(
    query: string,
    parameters: readonly QueryParameter[] = [],
    options: CallOptions = {},
  ): RowStream<{ readonly [column: string]: QueryValue }> {
    return this.#rows(asks.sql(query, parameters), options);
  }

  #rows(ask: Ask<QueryResult>, options: CallOptions): RowStream<QueryResult["rows"][number]> {
    return new RowStream(() => this.#pages(ask, options), ({ rows }) => rows);
  }

  async *#pages(
    { frame, read }: Ask<QueryResult>,
    options: CallOptions,
  ): AsyncGenerator<QueryResult, void> {
    const rows = this.#graph.stream(frame);
    const next = (id: number) => rows.next(id);
    try {
      // The call is what there is until the first rows come.
      const call = { operation: asks.operation(frame), frame };
      let page = await this.#calls.answer(call, next, options);
      while (page !== undefined) {
        yield read(new Answer(page));
        page = await this.#calls.calls.answer(next, options);
      }
    } finally {
      rows.close();
    }
  }
}
