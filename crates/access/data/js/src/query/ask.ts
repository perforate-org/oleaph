/**
 * What may be asked of a space's graph, each as the frame that asks it and
 * how its result is read. `crates/access/gql/src/query/statement/frame.rs` is the
 * other side.
 */

import { Reader, Writer } from "../frame.ts";
import type { NodeId } from "../node.ts";
import * as t from "./column.ts";
import { type QueryResult, readResult } from "./result.ts";
import { putSubGraph, type SubGraphOptions } from "./sub-graph.ts";
import { putParameter, putRecord, type QueryParameter } from "./value.ts";

/** Something to ask: the `frame` that does, and what `read` makes of the answer. */
export type Ask<T> = { readonly frame: Uint8Array; readonly read: (answer: Reader) => T };

/** Values by the names of properties. */
type Properties = { readonly [name: string]: QueryParameter };

/** What a new node starts with. */
export type NewNode = {
  /** Its labels, in any order. */
  readonly labels?: readonly string[];
  readonly properties?: Properties;
  /**
   * The nodes its edges will lead to or from. No edge is added: the node
   * goes on the shard that holds the most of them, where edges between them
   * are the cheapest, since an edge between two shards takes a transaction.
   */
  readonly near?: readonly NodeId[];
};

/** Which way edges are taken from a node: along them, against them, or both. */
export type Direction = "out" | "in" | "both";

/** Which edges of a node: those of any label unless one is given, and `"out"`. */
export type EdgeOptions = { readonly label?: string; readonly direction?: Direction };

/** What is asked of a new edge beside what it is. */
export type NewEdgeOptions = {
  /**
   * Whether the edge must close no cycle of edges of its label: it fails
   * then as `"constraint-violation"`. A folder is in no folder of its own.
   */
  readonly acyclic?: boolean;
};

const WAYS = { out: 0, in: 1, both: 2 } as const satisfies Record<Direction, number>;

const Tag = {
  gql: 0,
  addNode: 1,
  removeNode: 2,
  addEdge: 3,
  removeEdges: 4,
  setProperties: 5,
  addLabels: 6,
  removeLabels: 7,
  nodes: 8,
  neighbors: 9,
  edges: 10,
  degrees: 11,
  linked: 12,
  follow: 13,
  sql: 14,
  shortest: 15,
  mergeNodes: 16,
  addEdgeAcyclic: 17,
  within: 18,
} as const;

/** What a program calls those by that it calls by another name. */
const NAMES: { readonly [tag: string]: string } = {
  nodes: "getNodes",
  degrees: "degree",
  linked: "hasEdge",
  follow: "traverse",
  shortest: "shortestPath",
  addEdgeAcyclic: "addEdge",
};
const NAMED = new Map<number, string>(
  Object.entries(Tag).map(([tag, byte]) => [byte, NAMES[tag] ?? tag]),
);

/** The name of the method that asks what `frame` does. */
export function operation(frame: Uint8Array): string {
  return NAMED.get(new Reader(frame).byte()) ?? "query";
}

/** The text of the query that `frame` asks, if it asks one. */
export function query(frame: Uint8Array): string | undefined {
  const reader = new Reader(frame);
  const tag = reader.byte();
  return tag === Tag.gql || tag === Tag.sql ? reader.text() : undefined;
}

const asking = (what: keyof typeof Tag): Writer => new Writer().byte(Tag[what]);

/** How many there are, then each as `put` lays it. */
function many<T>(out: Writer, each: readonly T[], put: (out: Writer, one: T) => Writer): Writer {
  return each.reduce(put, out.unsigned(each.length));
}

const putName = (out: Writer, name: string): Writer => out.text(name);
const putNode = (out: Writer, node: NodeId): Writer => out.node(node);

function putHop(out: Writer, { label, direction = "out" }: EdgeOptions): Writer {
  const way: number | undefined = WAYS[direction];
  if (way === undefined) {
    throw new TypeError(`${direction} is no direction: "out", "in" or "both"`);
  }
  return many(out.byte(way), label === undefined ? [] : [label], putName);
}

/** An ask of `out` whose result `read` makes something of. */
function ask<T>({ frame }: Writer, read: (result: QueryResult) => T): Ask<T> {
  return { frame, read: (answer) => read(readResult(answer)) };
}

/** An ask of `out` that is done once it is answered. */
const change = (out: Writer): Ask<void> => ask(out, () => undefined);

/** The number in the column `name` of the only row, or zero if there is no row. */
function count(result: QueryResult, name: string): number {
  return result.as({ [name]: t.number })[0]?.[name] ?? 0;
}

/** What is asked of a graph, of a part of it instead. */
export type Within = <T>(ask: Ask<T>) => Ask<T>;

/** Asks all of a graph. */
export const all: Within = (ask) => ask;

/** Asks what `options` say is in a part, of all that `within` asks of. */
export function part(within: Within, options: SubGraphOptions): Within {
  const { frame: laid } = putSubGraph(asking("within"), options);
  return ({ frame, read }) => within({ frame: new Writer().raw(laid).raw(frame).frame, read });
}

/** The query `text`, in GQL, whose parameters `$name` are the values of `parameters`. */
export function gql(text: string, parameters: Properties): Ask<QueryResult> {
  return ask(putRecord(asking("gql").text(text), parameters), (result) => result);
}

/** The query `text`, in SQL, whose parameters `$1`, `$2`, … are `parameters` in order. */
export function sql(text: string, parameters: readonly QueryParameter[]): Ask<QueryResult> {
  return ask(putParameter(asking("sql").text(text), parameters), (result) => result);
}

export function addNode({ labels = [], properties = {}, near = [] }: NewNode): Ask<NodeId> {
  const placed = many(many(asking("addNode"), labels, putName), near, putNode);
  return ask(putRecord(placed, properties), (result) => {
    const [row] = result.as({ id: t.nodeId });
    return (row as { id: NodeId }).id;
  });
}

/** Whether there was such a node. */
export function removeNode(id: NodeId): Ask<boolean> {
  return ask(asking("removeNode").node(id), (result) => count(result, "removed") > 0);
}

/** Whether there were both. */
export function mergeNodes(keep: NodeId, other: NodeId): Ask<boolean> {
  return ask(asking("mergeNodes").node(keep).node(other), (result) => count(result, "merged") > 0);
}

export function addEdge(
  from: NodeId,
  to: NodeId,
  label: string,
  properties: Properties,
  { acyclic = false }: NewEdgeOptions,
): Ask<void> {
  const asked = asking(acyclic ? "addEdgeAcyclic" : "addEdge");
  return change(putRecord(asked.node(from).node(to).text(label), properties));
}

/** How many edges there were. */
export function removeEdges(from: NodeId, to: NodeId, label: string): Ask<number> {
  const asked = asking("removeEdges").node(from).node(to).text(label);
  return ask(asked, (result) => count(result, "removed"));
}

export function setProperties(id: NodeId, properties: Properties): Ask<void> {
  return change(putRecord(asking("setProperties").node(id), properties));
}

export function addLabels(id: NodeId, labels: readonly string[]): Ask<void> {
  return change(many(asking("addLabels").node(id), labels, putName));
}

export function removeLabels(id: NodeId, labels: readonly string[]): Ask<void> {
  return change(many(asking("removeLabels").node(id), labels, putName));
}

/** Each of `ids` as a node, `undefined` where there is none, in their order. */
export function getNodes(ids: readonly NodeId[]): Ask<Array<t.Node | undefined>> {
  return ask(many(asking("nodes"), ids, putNode), (result) => {
    const found = new Map(result.as({ node: t.node }).map(({ node }) => [node.id, node]));
    return ids.map((id) => found.get(id));
  });
}

export function hasEdge(from: NodeId, to: NodeId, label: string): Ask<boolean> {
  const asked = asking("linked").node(from).node(to).text(label);
  return ask(asked, ({ rows }) => rows.length > 0);
}

/** The node at the other end of each edge. */
export function neighbors(id: NodeId, options: EdgeOptions): Ask<NodeId[]> {
  const asked = putHop(many(asking("neighbors"), [id], putNode), options);
  return ask(asked, (result) => result.as({ neighbor: t.nodeId }).map((row) => row.neighbor));
}

export function edges(id: NodeId, options: EdgeOptions): Ask<t.Edge[]> {
  const asked = putHop(many(asking("edges"), [id], putNode), options);
  return ask(asked, (result) => result.as({ edge: t.edge }).map(({ edge }) => edge));
}

/** How many edges there are. */
export function degree(id: NodeId, options: EdgeOptions): Ask<number> {
  const asked = putHop(many(asking("degrees"), [id], putNode), options);
  return ask(asked, (result) => count(result, "degree"));
}

/** The nodes that `steps`, one after another, lead to from `starts`: each once. */
export function traverse(
  starts: readonly NodeId[],
  steps: readonly EdgeOptions[],
): Ask<NodeId[]> {
  const asked = many(many(asking("follow"), starts, putNode), steps, putHop);
  return ask(asked, (result) => result.as({ reached: t.nodeId }).map((row) => row.reached));
}

/** One of the shortest paths from one node to another, `undefined` if there is none. */
export function shortestPath(from: NodeId, to: NodeId, options: EdgeOptions): Ask<t.Path | undefined> {
  const asked = putHop(asking("shortest").node(from).node(to), options);
  return ask(asked, (result) => result.as({ path: t.path })[0]?.path);
}
