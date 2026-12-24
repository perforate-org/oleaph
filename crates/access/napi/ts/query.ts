/**
 * Queries and their answers: a query goes as its text, in its language, and
 * its parameters, an answer comes as its columns and its rows. `driver/src/query.rs` is
 * the other side.
 */

import { type Reader, Writer } from "./frame.ts";
import { row, type Row, type Shape } from "./query/types.ts";
import { type Parameter, putParameter, putRecord, type Queried, readValue } from "./query/value.ts";

/** What a query answers: rows of as many values as there are columns. */
export class Answer {
  /** What the columns are called. Two may be called the same. */
  readonly columns: readonly string[];
  readonly rows: ReadonlyArray<readonly Queried[]>;

  /** @internal */
  constructor(columns: readonly string[], rows: ReadonlyArray<readonly Queried[]>) {
    this.columns = columns;
    this.rows = rows;
  }

  /**
   * The rows as objects of the columns that `shape` names, each checked to
   * be what `shape` says: `answer.as({ name: types.text, age: types.number })`.
   * It fails as `"mistyped"` when there is no such column or a value is of
   * another type; `types.nullable` lets one be `null`.
   */
  as<const S extends Shape>(shape: S): Array<Row<S>> {
    const places = new Map(this.columns.map((column, at) => [column, at]));
    return this.rows.map((values) => row(shape, (field) => values[places.get(field) ?? -1]));
  }
}

/** The languages of queries, as `Text` of `oleaph-gql` numbers them. */
const Language = { gql: 1, sql: 2 } as const;

/** Lays out the query `text`, in GQL, with `parameters` by their names. */
export function putGql(text: string, parameters: { readonly [name: string]: Parameter }): Writer {
  return putRecord(new Writer().byte(Language.gql).text(text), parameters);
}

/** Lays out the query `text`, in SQL, with `parameters`, `$1` first. */
export function putSql(text: string, parameters: readonly Parameter[]): Writer {
  return putParameter(new Writer().byte(Language.sql).text(text), parameters);
}

/** The answer that `read` holds. */
export function readAnswer(read: Reader): Answer {
  const columns = Array.from({ length: read.unsigned() }, () => read.text());
  const rows = Array.from({ length: read.unsigned() }, () => columns.map(() => readValue(read)));
  return new Answer(columns, rows);
}
