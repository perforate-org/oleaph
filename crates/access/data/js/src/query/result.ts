/**
 * The results of queries, which come as their columns and their rows.
 * `crates/access/gql/src/query/frame.rs` is the other side.
 */

import type { Reader } from "../frame.ts";
import { row, type Row, type Shape } from "./column.ts";
import { Decimal } from "./decimal.ts";
import { type QueryValue, readValue } from "./value.ts";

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

/** What the columns of a result are called, and what reads a row of it. */
export type Columns = {
  readonly names: readonly string[];
  readonly row: (read: Reader) => QueryResult["rows"][number];
};

/** The columns that are next in `read`. */
export function readColumns(read: Reader): Columns {
  const columns = Array.from({ length: read.unsigned() }, () => ({ name: read.text(), scale: read.byte() }));
  return {
    names: columns.map(({ name }) => name),
    row: (read) =>
      Object.fromEntries(columns.map(({ name, scale }) => [name, shown(readValue(read), scale)])),
  };
}

/** The result that `read` holds. */
export function readResult(read: Reader): QueryResult {
  const { names, row } = readColumns(read);
  return new QueryResult(names, Array.from({ length: read.unsigned() }, () => row(read)));
}

/** `value`, if it is a decimal, with at least `scale` digits after the point. */
function shown(value: QueryValue, scale: number): QueryValue {
  return value instanceof Decimal ? value.padded(scale) : value;
}
