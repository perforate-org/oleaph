/**
 * The space's graph, read and changed by the names queries use: nodes with
 * labels and properties, and directed edges between them, each with a label
 * and properties.
 *
 * It is the graph that `db.gql` queries, and these are the methods of
 * `@oleaph/client`'s graph, answered within the call. Each is one small query:
 * it sees what the call changed before, and makes all of its change or none,
 * with the call's other writes. Reads find nothing at a node that is not
 * there, and changes to it throw a `GraphError` whose `code` is
 * `"node-not-found"`.
 */

import type {
  Edge,
  EdgeOptions,
  NewEdgeOptions,
  NewNode,
  Node,
  NodeId,
  Path,
  QueryParameter,
} from "@oleaph/data";
import { asks } from "@oleaph/data/wire";

import { answered } from "./gql.ts";

/** Values by the names of properties. */
type Properties = Readonly<Record<string, QueryParameter>>;

/** The node `id`, or `undefined` if there is none. */
export function getNode(id: NodeId): Node | undefined {
  return getNodes([id])[0];
}

/** The nodes `ids`, in their order: `undefined` for each that is not there. */
export function getNodes(ids: readonly NodeId[]): Array<Node | undefined> {
  return answered(asks.getNodes(ids));
}

/** Whether there is an edge of `label` from `from` to `to`. */
export function hasEdge(from: NodeId, to: NodeId, label: string): boolean {
  return answered(asks.hasEdge(from, to, label));
}

/**
 * The nodes at the other end of `id`'s edges, once for each edge, in no set
 * order: of all that leave it, or of those that `options` say.
 *
 * ```ts
 * db.graph.neighbors(alice, { label: "FOLLOWS" }); // whom she follows
 * db.graph.neighbors(alice, { label: "FOLLOWS", direction: "in" }); // who follow her
 * ```
 */
export function neighbors(id: NodeId, options: EdgeOptions = {}): NodeId[] {
  return answered(asks.neighbors(id, options));
}

/** The edges `neighbors` takes, with their properties. */
export function edges(id: NodeId, options: EdgeOptions = {}): Edge[] {
  return answered(asks.edges(id, options));
}

/** How many edges `neighbors` takes. */
export function degree(id: NodeId, options: EdgeOptions = {}): number {
  return answered(asks.degree(id, options));
}

/**
 * The nodes that `steps`, one after another, lead to from `starts`, each once,
 * in no set order.
 */
export function traverse(starts: readonly NodeId[], steps: readonly EdgeOptions[]): NodeId[] {
  return answered(asks.traverse(starts, steps));
}

/**
 * One of the shortest paths from one node to another: its nodes, both ends
 * among them, and the edges between them. `undefined` if none leads there.
 *
 * It takes edges of any label, along them, unless `options` say otherwise:
 *
 * ```ts
 * const path = db.graph.shortestPath(alice, bob, { label: "KNOWS", direction: "both" });
 * path?.nodes.map((node) => node.properties.name); // ["Alice", "Carol", "Bob"]
 * ```
 */
export function shortestPath(from: NodeId, to: NodeId, options: EdgeOptions = {}): Path | undefined {
  return answered(asks.shortestPath(from, to, options));
}

/**
 * Adds a node:
 *
 * ```ts
 * const alice = db.graph.addNode({ labels: ["Person"], properties: { name: "Alice" } });
 * ```
 */
export function addNode(node: NewNode = {}): NodeId {
  return answered(asks.addNode(node));
}

/**
 * Removes the node `id` and every edge at it, returning whether there was one.
 * Its id is never used again. What a map keeps under it is not the graph's,
 * and stays. A node of more than 16,384 edges does not go within a call, and
 * is refused.
 */
export function removeNode(id: NodeId): boolean {
  return answered(asks.removeNode(id));
}

/**
 * Makes two nodes one, returning whether there were both. `keep` gets the edges
 * of `other`, its labels, and the properties that `keep` lacks; `other` is gone
 * then. An edge between the two goes too. A node of more than 16,384 edges is
 * not moved within a call, and is refused.
 *
 * ```ts
 * db.graph.mergeNodes(alice, aliceAgain); // one person signed up twice
 * ```
 */
export function mergeNodes(keep: NodeId, other: NodeId): boolean {
  return answered(asks.mergeNodes(keep, other));
}

/**
 * Gives the node `id` each of `properties`, in place of any value it had:
 * `null` takes the property away. Its other properties stay.
 */
export function setProperties(id: NodeId, properties: Properties): void {
  answered(asks.setProperties(id, properties));
}

/** Gives the node `id` those of `labels` that it does not have. */
export function addLabels(id: NodeId, labels: readonly string[]): void {
  answered(asks.addLabels(id, labels));
}

/** Takes those of `labels` that the node `id` has away from it. */
export function removeLabels(id: NodeId, labels: readonly string[]): void {
  answered(asks.removeLabels(id, labels));
}

/**
 * Adds an edge from `from` to `to`, beside any there are already.
 *
 * With `acyclic`, only where that closes no cycle of edges of `label`:
 * otherwise it fails as `"constraint-violation"`.
 *
 * ```js
 * db.graph.addEdge(folder, inner, "CONTAINS", {}, { acyclic: true });
 * ```
 */
export function addEdge(
  from: NodeId,
  to: NodeId,
  label: string,
  properties: Properties = {},
  options: NewEdgeOptions = {},
): void {
  answered(asks.addEdge(from, to, label, properties, options));
}

/** Removes every edge of `label` from `from` to `to`, returning how many there were. */
export function removeEdges(from: NodeId, to: NodeId, label: string): number {
  return answered(asks.removeEdges(from, to, label));
}
