/**
 * Queries and their results: a query goes as its text and a record of its
 * parameters, a result comes as its columns and its rows.
 * `crates/access/driver/src/query.rs` is the other side.
 */

import { type Reader, Writer } from "../frame.ts";
import { row, type Row, type Shape } from "./column.ts";
import { type QueryParameter, putRecord, type QueryValue, readValue } from "./value.ts";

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
   * fails with a `DecodeError` when there is no such column or a value is of
   * another type; `t.nullable` lets one be `null`.
   */
  as<const S extends Shape>(shape: S): Array<Row<S>> {
    return this.rows.map((values) => row(shape, values));
  }
}

/** Lays out the query `text` with `parameters`. */
export function putQuery(text: string, parameters: { readonly [name: string]: QueryParameter }): Writer {
  return putRecord(new Writer().text(text), parameters);
}

/** The result that `read` holds. */
export function readResult(read: Reader): QueryResult {
  const columns = Array.from({ length: read.unsigned() }, () => read.text());
  const rows = Array.from({ length: read.unsigned() }, () =>
    Object.fromEntries(columns.map((column) => [column, readValue(read)])),
  );
  return new QueryResult(columns, rows);
}
