/** The space's graph, read and changed by the names queries use. */

import type {
  Edge,
  EdgeOptions,
  NewEdgeOptions,
  NewNode,
  Node,
  NodeId,
  Path,
  QueryParameter,
  QueryResult,
  SubGraphOptions,
} from "@oleaph/data";
import { type Ask, asks, type Within } from "@oleaph/data/wire";

import { answered } from "./gql.ts";

/** Values by the names of properties. */
type Properties = Readonly<Record<string, QueryParameter>>;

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
export class Graph {
  readonly #within: Within;

  /** @internal */
  constructor(within: Within = asks.all) {
    this.#within = within;
  }

  /** @internal */
  protected ask<T>(ask: Ask<T>): T {
    return answered(this.#within(ask));
  }

  /** The node `id`, or `undefined` if there is none. */
  getNode(id: NodeId): Node | undefined {
    return this.getNodes([id])[0];
  }

  /** The nodes `ids`, in their order: `undefined` for each that is not there. */
  getNodes(ids: readonly NodeId[]): Array<Node | undefined> {
    return this.ask(asks.getNodes(ids));
  }

  /** Whether there is an edge of `label` from `from` to `to`. */
  hasEdge(from: NodeId, to: NodeId, label: string): boolean {
    return this.ask(asks.hasEdge(from, to, label));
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
  neighbors(id: NodeId, options: EdgeOptions = {}): NodeId[] {
    return this.ask(asks.neighbors(id, options));
  }

  /** The edges `neighbors` takes, with their properties. */
  edges(id: NodeId, options: EdgeOptions = {}): Edge[] {
    return this.ask(asks.edges(id, options));
  }

  /** How many edges `neighbors` takes. */
  degree(id: NodeId, options: EdgeOptions = {}): number {
    return this.ask(asks.degree(id, options));
  }

  /**
   * The nodes that `steps`, one after another, lead to from `starts`, each once,
   * in no set order.
   */
  traverse(starts: readonly NodeId[], steps: readonly EdgeOptions[]): NodeId[] {
    return this.ask(asks.traverse(starts, steps));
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
  shortestPath(from: NodeId, to: NodeId, options: EdgeOptions = {}): Path | undefined {
    return this.ask(asks.shortestPath(from, to, options));
  }

  /**
   * Adds a node:
   *
   * ```ts
   * const alice = db.graph.addNode({ labels: ["Person"], properties: { name: "Alice" } });
   * ```
   */
  addNode(node: NewNode = {}): NodeId {
    return this.ask(asks.addNode(node));
  }

  /**
   * Removes the node `id` and every edge at it, returning whether there was one.
   * Its id is never used again. What a map keeps under it is not the graph's,
   * and stays. A node of more than 16,384 edges does not go within a call, and
   * is refused.
   */
  removeNode(id: NodeId): boolean {
    return this.ask(asks.removeNode(id));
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
  mergeNodes(keep: NodeId, other: NodeId): boolean {
    return this.ask(asks.mergeNodes(keep, other));
  }

  /**
   * Gives the node `id` each of `properties`, in place of any value it had:
   * `null` takes the property away. Its other properties stay.
   */
  setProperties(id: NodeId, properties: Properties): void {
    this.ask(asks.setProperties(id, properties));
  }

  /** Gives the node `id` those of `labels` that it does not have. */
  addLabels(id: NodeId, labels: readonly string[]): void {
    this.ask(asks.addLabels(id, labels));
  }

  /** Takes those of `labels` that the node `id` has away from it. */
  removeLabels(id: NodeId, labels: readonly string[]): void {
    this.ask(asks.removeLabels(id, labels));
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
  addEdge(
    from: NodeId,
    to: NodeId,
    label: string,
    properties: Properties = {},
    options: NewEdgeOptions = {},
  ): void {
    this.ask(asks.addEdge(from, to, label, properties, options));
  }

  /** Removes every edge of `label` from `from` to `to`, returning how many there were. */
  removeEdges(from: NodeId, to: NodeId, label: string): number {
    return this.ask(asks.removeEdges(from, to, label));
  }

  /**
   * A part of the graph: the nodes and edges that `options` choose, by label
   * and by their properties, or all of either. An edge is in it only if both of
   * its ends are.
   *
   * ```ts
   * const open = db.graph.subGraph({
   *   nodes: { Person: { public: true }, Post: {} },
   *   edges: ["FOLLOWS", "WROTE"],
   * });
   * open.neighbors(alice, { label: "FOLLOWS" }); // those who are public
   * ```
   *
   * It is read and changed as if nothing else were there. What would leave
   * something outside of it, as a new node that it does not choose, fails as
   * `"constraint-violation"`. Only a node that is removed, or made one with
   * another, takes edges with it that are outside. A part of a part has what
   * both choose.
   */
  subGraph(options: SubGraphOptions): SubGraph {
    return new SubGraph(asks.part(this.#within, options));
  }
}

/** A part of the space's graph, as {@link Graph.subGraph} chose it. */
export class SubGraph extends Graph {
  /** What it answers `query`, as `db.gql` does: nothing else is found or changed. */
  gql(query: string, parameters: Properties = {}): QueryResult {
    return this.ask(asks.gql(query, parameters));
  }

  /** The same in SQL, as `db.sql` has it. */
  sql(query: string, parameters: readonly QueryParameter[] = []): QueryResult {
    return this.ask(asks.sql(query, parameters));
  }
}

/** All of the space's graph. */
// Pure, for an app that never asks not to carry the engine.
export const graph = /* @__PURE__ */ new Graph();
