/**
 * What the values in a query's answer are expected to be: each a check that
 * gives the value the type it names, for `Answer.as`.
 */

import type { NodeId } from "@oleaph/data";

import { OleaphError } from "../error.ts";
import { Chrono } from "./chrono.ts";
import { Decimal } from "./decimal.ts";
import type { Queried } from "./value.ts";

/** What a value is expected to be. */
export interface Type<T> {
  /** `value` as a `T`; fails as `"type-mismatch"` when it is none. */
  read(value: Queried): T;
}

/** What the fields of a record, or the columns of an answer, are. */
export type Shape = { readonly [field: string]: Type<unknown> };

/** A record or a row whose fields are as `S` says. */
export type Row<S extends Shape> = { -readonly [F in keyof S]: S[F] extends Type<infer T> ? T : never };

/** A node: its id, and its labels and properties by their names. */
export type Node = {
  readonly id: NodeId;
  readonly labels: readonly string[];
  readonly properties: { readonly [name: string]: Queried };
};

/** An edge: the name of its label, and the nodes it leads from and to. */
export type Edge = { readonly label: string; readonly from: NodeId; readonly to: NodeId };

/** A path: its nodes in order, and the edges between them. */
export type Path = { readonly nodes: readonly Node[]; readonly edges: readonly Edge[] };

/** The type that `check` finds `what` in a value by, if it is one. */
function type<T>(what: string, check: (value: Queried) => T | undefined): Type<T> {
  return {
    read(value) {
      const found = check(value);
      if (found === undefined) {
        throw new OleaphError("type-mismatch", `${shown(value)} is not ${what}`);
      }
      return found;
    },
  };
}

/** What `value` is, for a person: not itself, which may be long or secret. */
function shown(value: Queried): string {
  if (value === null) return "NULL";
  if (value instanceof Uint8Array) return "a value of bytes";
  if (value instanceof Decimal) return "a decimal";
  if (value instanceof Chrono) return `a ${value.parts.kind}`;
  if (Array.isArray(value)) return "a list";
  return typeof value === "object" ? "a record" : `a ${typeof value}`;
}

/** Any value, as it is. */
export const any: Type<Queried> = { read: (value) => value };

/** Text. */
export const text: Type<string> = type("text", (value) =>
  typeof value === "string" ? value : undefined,
);

/** A truth. */
export const bool: Type<boolean> = type("a truth", (value) =>
  typeof value === "boolean" ? value : undefined,
);

/** Bytes. */
export const bytes: Type<Uint8Array> = type("bytes", (value) =>
  value instanceof Uint8Array ? value : undefined,
);

/**
 * A number: a float, an integer that JavaScript holds exactly as one, or the
 * float nearest to a decimal.
 */
export const number: Type<number> = type("a number, or is too large for one", (value) => {
  if (typeof value === "number") return value;
  if (value instanceof Decimal) return value.toNumber();
  if (typeof value !== "bigint") return undefined;
  const near = Number(value);
  return Number.isSafeInteger(near) ? near : undefined;
});

/** An integer of any width. */
export const bigint: Type<bigint> = type("an integer", (value) => {
  if (typeof value === "bigint") return value;
  return typeof value === "number" && Number.isInteger(value) ? BigInt(value) : undefined;
});

/** An exact decimal, or an integer as one. */
export const decimal: Type<Decimal> = type("a decimal", (value) => {
  if (value instanceof Decimal) return value;
  return typeof value === "bigint" ? new Decimal(value) : undefined;
});

/** A date, a time or a duration. */
export const chrono: Type<Chrono> = type("a date, a time or a duration", (value) =>
  value instanceof Chrono ? value : undefined,
);

/** The moment a date or a datetime is, to the millisecond. */
export const date: Type<Date> = type("a moment", (value) =>
  value instanceof Chrono ? value.toDate() : undefined,
);

/** A `T`, or `null`. */
export const nullable = <T>(of: Type<T>): Type<T | null> => ({
  read: (value) => (value === null ? null : of.read(value)),
});

/** A list of `T`s. */
export function list<T>(of: Type<T>): Type<T[]> {
  return type("a list", (value) =>
    Array.isArray(value) ? value.map((entry) => of.read(entry)) : undefined,
  );
}

/** A record whose fields are as `shape` says. It may have others. */
export function record<const S extends Shape>(shape: S): Type<Row<S>> {
  return type("a record", (value) => {
    if (!isRecord(value)) return undefined;
    return row(shape, (field) => (Object.hasOwn(value, field) ? value[field] : undefined));
  });
}

/** The id of a node, as `element_id(n)`. */
export const nodeId: Type<NodeId> = { read: (value) => number.read(value) as NodeId };

/** A node. */
export const node: Type<Node> = record({
  id: nodeId,
  labels: list(text),
  properties: type("a record", (value) => (isRecord(value) ? value : undefined)),
});

/** An edge. */
export const edge: Type<Edge> = record({ label: text, from: nodeId, to: nodeId });

/** A path. */
export const path: Type<Path> = record({ nodes: list(node), edges: list(edge) });

/**
 * What `shape` reads of the values `at` gives by their names. It fails as
 * `"type-mismatch"`, naming the field, when one is missing or of another type.
 */
export function row<S extends Shape>(
  shape: S,
  at: (field: string) => Queried | undefined,
): Row<S> {
  const fields = Object.entries(shape).map(([field, type]) => {
    const value = at(field);
    if (value === undefined) {
      throw new OleaphError("type-mismatch", `there is no ${field}`);
    }
    try {
      return [field, type.read(value)];
    } catch (error) {
      if (!(error instanceof OleaphError)) throw error;
      throw new OleaphError("type-mismatch", `${field}: ${error.message}`, { cause: error });
    }
  });
  return Object.fromEntries(fields) as Row<S>;
}

function isRecord(value: Queried): value is { readonly [field: string]: Queried } {
  const others = [Uint8Array, Decimal, Chrono, Array];
  return typeof value === "object" && value !== null && !others.some((of) => value instanceof of);
}
