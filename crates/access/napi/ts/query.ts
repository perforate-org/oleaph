/**
 * Queries and their results: a query goes as its text, in its language, and
 * its parameters, a result comes as its columns and its rows. `driver/src/query.rs` is
 * the other side.
 */

import { type Reader, Writer } from "./frame.ts";
import { row, type Row, type Shape } from "./t.ts";
import { type QueryParameter, putParameter, putRecord, type QueryValue, readValue } from "./query/value.ts";

/** What a query answers: rows, each an object of its columns by their names. */
export class QueryResult {
  /** What the columns are called, in their order. */
  readonly columns: readonly string[];
  readonly rows: ReadonlyArray<{ readonly [column: string]: QueryValue }>;

  /** @internal */
  constructor(columns: QueryResult["columns"], rows: QueryResult["rows"]) {
    this.columns = columns;
    this.rows = rows;
  }

  /**
   * The rows with the columns that `shape` names, each value checked to be of
   * its type, and typed so: `result.as({ name: t.text, age: t.number })`. It
   * fails as `"type-mismatch"` when there is no such column or a value is of
   * another type; `t.nullable` lets one be `null`.
   */
  as<const S extends Shape>(shape: S): Array<Row<S>> {
    return this.rows.map((values) => row(shape, values));
  }
}

/** The languages of queries, as `Text` of `oleaph-gql` numbers them. */
const Language = { gql: 1, sql: 2 } as const;

/** Lays out the query `text`, in GQL, with `parameters` by their names. */
export function putGql(text: string, parameters: { readonly [name: string]: QueryParameter }): Writer {
  return putRecord(new Writer().byte(Language.gql).text(text), parameters);
}

/** Lays out the query `text`, in SQL, with `parameters`, `$1` first. */
export function putSql(text: string, parameters: readonly QueryParameter[]): Writer {
  return putParameter(new Writer().byte(Language.sql).text(text), parameters);
}

/** The result that `read` holds. */
export function readResult(read: Reader): QueryResult {
  const columns = Array.from({ length: read.unsigned() }, () => read.text());
  const rows = Array.from({ length: read.unsigned() }, () =>
    Object.fromEntries(columns.map((column) => [column, readValue(read)])),
  );
  return new QueryResult(columns, rows);
}
