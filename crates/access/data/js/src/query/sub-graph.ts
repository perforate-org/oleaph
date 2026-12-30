/**
 * What a part of a graph is, as `crates/access/gql/src/catalog/permit/sub_graph.rs`
 * reads it.
 */

import type { Writer } from "../frame.ts";
import { putParameter, type QueryParameter } from "./value.ts";

/** How each comparison lies. */
const COMPARISONS = { eq: 0, ne: 1, lt: 2, lte: 3, gt: 4, gte: 5 } as const;

/** What a property is compared with: a record of fields only as `{ eq: record }`. */
type Compared = Exclude<QueryParameter, null | { readonly [field: string]: QueryParameter }>;

/**
 * How a property compares: every one that is given holds. `eq` is equal, `ne`
 * is not, `lt` and `gt` are less and greater, and `lte` and `gte` or equal.
 */
export type Comparison = {
  readonly [how in keyof typeof COMPARISONS]?: Exclude<QueryParameter, null>;
};

/**
 * What holds of a node or an edge, by its properties: each equals the value
 * given, or compares as said. None does that is not there.
 */
export type Conditions = { readonly [property: string]: Compared | Comparison };

/** Those of some labels: all of them, or where the conditions hold. */
export type Selection = readonly string[] | { readonly [label: string]: Conditions };

/** Which nodes and edges are in a part of a graph: all of them unless said. */
export type SubGraphOptions = {
  readonly nodes?: Selection;
  readonly edges?: Selection;
};

type Test = readonly [property: string, comparison: number, value: QueryParameter];

/** Whether `value` is what an object literal makes. */
function isLiteral(value: Compared | Comparison): value is Comparison {
  const prototype: unknown = typeof value === "object" ? Object.getPrototypeOf(value) : undefined;
  return prototype === null || prototype === Object.prototype;
}

function tests(conditions: Conditions): Test[] {
  return Object.entries(conditions).flatMap(([property, condition]) => {
    const comparison: Comparison = isLiteral(condition) ? condition : { eq: condition };
    return Object.entries(comparison)
      .filter(([, value]) => value !== undefined)
      .map(([how, value]): Test => {
        const tag: number | undefined = COMPARISONS[how as keyof Comparison];
        if (tag === undefined) {
          throw new TypeError(`${property}: ${how} is no comparison: ${Object.keys(COMPARISONS).join(", ")}`);
        }
        if (value === null) {
          throw new TypeError(`${property}: nothing compares with null`);
        }
        return [property, tag, value];
      });
  });
}

function putTest(out: Writer, [property, comparison, value]: Test): Writer {
  // One value to compare with, where a grant may have several.
  const laid = out.text(property).byte(comparison).byte(1).unsigned(1);
  return laid.sized(() => putParameter(laid, value));
}

function putSelection(out: Writer, selection: Selection | undefined): Writer {
  if (selection === undefined) {
    return out.byte(0);
  }
  const labels = Array.isArray(selection)
    ? [...new Set<string>(selection)].map((label) => [label, {}] as const)
    : Object.entries(selection as { readonly [label: string]: Conditions });
  return labels.reduce((laid, [label, conditions]) => {
    const all = tests(conditions);
    return all.reduce(putTest, laid.text(label).unsigned(all.length));
  }, out.byte(1).unsigned(labels.length));
}

/** Appends which nodes, then which edges. */
export function putSubGraph(out: Writer, { nodes, edges }: SubGraphOptions): Writer {
  return putSelection(putSelection(out, nodes), edges);
}
