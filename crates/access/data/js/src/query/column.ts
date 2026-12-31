/**
 * The types of what a program reads and writes: of the keys and the values of
 * maps, and of the columns of a query's result,
 * for `QueryResult.as`. Text is `t.text` in all three.
 */

import { DecodeError } from "../decode-error.ts";
import type { NodeId } from "../node.ts";
import { checked, type StandardSchema } from "../schema.ts";
import * as data from "../type.ts";
import { Decimal } from "./decimal.ts";
import { isNamed, isTemporal, nameOf, type Named } from "./named.ts";
import { Cidr, Inet } from "./network.ts";
import { Uuid } from "./uuid.ts";
import type { QueryValue } from "./value.ts";

export * from "../type.ts";

/** A type a column of a query's result, or a value in one, may be of. */
export interface ColumnType<T> {
  /** `value` as a `T`; fails with a {@link DecodeError} when it is none. */
  read(value: QueryValue): T;
}

/** What the fields of a record, or the columns of a result, are. */
export type Shape = { readonly [field: string]: ColumnType<unknown> };

/** A record or a row whose fields are as `S` says: `Row<typeof shape>`. */
export type Row<S extends Shape> = { -readonly [F in keyof S]: S[F] extends ColumnType<infer T> ? T : never };

/** A node: its id, and its labels and properties by their names. */
export type Node = {
  readonly id: NodeId;
  readonly labels: readonly string[];
  readonly properties: { readonly [name: string]: QueryValue };
};

/** An edge: the name of its label, the nodes it leads from and to, and its properties. */
export type Edge = {
  readonly label: string;
  readonly from: NodeId;
  readonly to: NodeId;
  readonly properties: { readonly [name: string]: QueryValue };
};

/** A path: its nodes in order, and the edges between them. */
export type Path = { readonly nodes: readonly Node[]; readonly edges: readonly Edge[] };

/** The type that `check` finds `what` in a value by, if it is one. */
function type<T>(what: string, check: (value: QueryValue) => T | undefined): ColumnType<T> {
  return {
    read(value) {
      const found = check(value);
      if (found === undefined) {
        throw new DecodeError(`${shown(value)} is not ${what}`);
      }
      return found;
    },
  };
}

/** What `value` is, for a person: not itself, which may be long or secret. */
function shown(value: QueryValue): string {
  if (value === null) return "NULL";
  if (value instanceof Uint8Array) return "a value of bytes";
  if (value instanceof Decimal) return "a decimal";
  if (value instanceof Uuid) return "a UUID";
  if (value instanceof Inet) return "an address";
  if (value instanceof Cidr) return "a network";
  if (typeof value === "object" && isTemporal(value)) return `a ${nameOf(value)}`;
  if (Array.isArray(value)) return "a list";
  return typeof value === "object" ? "a record" : `a ${typeof value}`;
}

/** Any value, as it is. */
export const any: ColumnType<QueryValue> = { read: (value) => value };

/** Text. */
export const text: data.DataType<string> & ColumnType<string> = {
  ...data.text,
  ...type("text", (value) => (typeof value === "string" ? value : undefined)),
};

/** `true` or `false`: as keys, `false` comes first. */
export const bool: data.DataType<boolean> & ColumnType<boolean> = {
  ...data.bool,
  ...type("a truth", (value) => (typeof value === "boolean" ? value : undefined)),
};

/** Bytes. */
export const bytes: data.DataType<Uint8Array> & ColumnType<Uint8Array> = {
  ...data.bytes,
  ...type("bytes", (value) => (value instanceof Uint8Array ? value : undefined)),
};

/**
 * A number: a float, an integer that JavaScript holds exactly as one, or the
 * float nearest to a decimal.
 */
export const number: ColumnType<number> = type("a number, or is too large for one", (value) => {
  if (typeof value === "number") return value;
  if (value instanceof Decimal) return value.toNumber();
  if (typeof value !== "bigint") return undefined;
  const near = Number(value);
  return Number.isSafeInteger(near) ? near : undefined;
});

/** An integer of any width. */
export const bigint: ColumnType<bigint> = type("an integer", (value) => {
  if (typeof value === "bigint") return value;
  return typeof value === "number" && Number.isInteger(value) ? BigInt(value) : undefined;
});

/** An exact decimal, or an integer as one. */
export const decimal: ColumnType<Decimal> = type("a decimal", (value) => {
  if (value instanceof Decimal) return value;
  return typeof value === "bigint" ? new Decimal(value) : undefined;
});

/** A UUID. */
export const uuid: ColumnType<Uuid> = type("a UUID", (value) =>
  value instanceof Uuid ? value : undefined,
);

/** An address in a network. */
export const inet: ColumnType<Inet> = type("an address", (value) =>
  value instanceof Inet ? value : undefined,
);

/** A network. */
export const cidr: ColumnType<Cidr> = type("a network", (value) =>
  value instanceof Cidr ? value : undefined,
);

/**
 * A JSON document or a part of one, as `JSON.parse` would give it, which
 * `schema` checks, as in {@link data.json}.
 */
export const json = <T>(schema?: StandardSchema<T>): data.ValueType<T> & ColumnType<T> => ({
  ...data.json(schema),
  read: (value) => (schema ? checked(schema, value) : (value as T)),
});

/** `value` as the type that goes by `name`, if it is of that one. */
function named<N extends keyof Named>(value: QueryValue, name: N): Named[N] | undefined {
  return typeof value === "object" && value !== null && isNamed(value, name) ? value : undefined;
}

const temporal = <N extends keyof Named>(name: N): ColumnType<Named[N]> =>
  type(`a ${name}`, (value) => named(value, name));

/** A `DATE`. */
export const plainDate: ColumnType<Named["Temporal.PlainDate"]> = temporal("Temporal.PlainDate");

/** A `LOCAL TIME`. */
export const plainTime: ColumnType<Named["Temporal.PlainTime"]> = temporal("Temporal.PlainTime");

/** A `LOCAL DATETIME`. */
export const plainDateTime: ColumnType<Named["Temporal.PlainDateTime"]> = temporal("Temporal.PlainDateTime");

/** A `DATETIME`. */
export const instant: ColumnType<Named["Temporal.Instant"]> = temporal("Temporal.Instant");

/** A `ZONED DATETIME`. */
export const zonedDateTime: ColumnType<Named["Temporal.ZonedDateTime"]> = temporal("Temporal.ZonedDateTime");

/** A `DURATION`. */
export const duration: ColumnType<Named["Temporal.Duration"]> = temporal("Temporal.Duration");

/** A `TIME` or a `ZONED TIME`. */
export const zonedTime: ColumnType<Named["ZonedTime"]> = temporal("ZonedTime");

/** The moment a `DATETIME` or a `ZONED DATETIME` is, to the millisecond, as a `Date`. */
export const date: ColumnType<Date> = type("a moment", (value) => {
  const moment = named(value, "Temporal.Instant") ?? named(value, "Temporal.ZonedDateTime");
  return moment === undefined ? undefined : new Date(moment.epochMilliseconds);
});

/** A `T`, or `null`. */
export const nullable = <T>(of: ColumnType<T>): ColumnType<T | null> => ({
  read: (value) => (value === null ? null : of.read(value)),
});

/** A list of `T`s. */
export function list<T>(of: ColumnType<T>): ColumnType<T[]> {
  return type("a list", (value) =>
    Array.isArray(value) ? value.map((entry) => of.read(entry)) : undefined,
  );
}

/** A record whose fields are as `shape` says. It may have others. */
export function record<const S extends Shape>(shape: S): ColumnType<Row<S>> {
  return type("a record", (value) => {
    return isRecord(value) ? row(shape, value) : undefined;
  });
}

/** The id of a node: a key of what a program keeps about it, or `element_id(n)`. */
export const nodeId: data.KeyPartType<NodeId> & ColumnType<NodeId> = {
  ...data.nodeId,
  read: (value) => number.read(value) as NodeId,
};

/** Properties, by their names. */
const properties = type("a record", (value) => (isRecord(value) ? value : undefined));

/** A node. */
export const node: ColumnType<Node> = record({ id: nodeId, labels: list(text), properties });

/** An edge. */
export const edge: ColumnType<Edge> = record({
  label: text,
  from: nodeId,
  to: nodeId,
  properties,
});

/** A path. */
export const path: ColumnType<Path> = record({ nodes: list(node), edges: list(edge) });

/**
 * What `shape` reads of `values`, by their names. It fails
 * with a {@link DecodeError}, naming the field, when one is missing or of another type.
 */
export function row<S extends Shape>(
  shape: S,
  values: { readonly [field: string]: QueryValue },
): Row<S> {
  const fields = Object.entries(shape).map(([field, type]) => {
    const value = Object.hasOwn(values, field) ? values[field] : undefined;
    if (value === undefined) {
      throw new DecodeError(`there is no ${field}`);
    }
    try {
      return [field, type.read(value)];
    } catch (error) {
      if (!(error instanceof DecodeError)) throw error;
      throw new DecodeError(`${field}: ${error.message}`, { cause: error });
    }
  });
  return Object.fromEntries(fields) as Row<S>;
}

function isRecord(value: QueryValue): value is { readonly [field: string]: QueryValue } {
  const others = [Uint8Array, Decimal, Uuid, Inet, Cidr, Array];
  if (typeof value !== "object" || value === null || isTemporal(value)) return false;
  return !others.some((of) => value instanceof of);
}
