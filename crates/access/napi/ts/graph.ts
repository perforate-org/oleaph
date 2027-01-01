/** A space's graph, read and changed by the names queries use. */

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

import type * as native from "../native/binding.cjs";
import { returned } from "./error.ts";
import { LiveView } from "./live.ts";
import type { CallOptions } from "./options.ts";
import { StreamView } from "./stream.ts";
import type { Traced } from "./trace.ts";

/** Values by the names of properties. */
type Properties = Readonly<Record<string, QueryParameter>>;

/** What can be read of a graph, as it is now and as it was alike. */
export abstract class GraphReads {
  /** @internal */
  protected abstract ask<T>(ask: Ask<T>, options: CallOptions): Promise<T>;

  /** The node `id`, or `undefined` if there is none. */
  async getNode(id: NodeId, options: CallOptions = {}): Promise<Node | undefined> {
    const [node] = await this.getNodes([id], options);
    return node;
  }

  /** The nodes `ids`, in their order: `undefined` for each that is not there. */
  getNodes(ids: readonly NodeId[], options: CallOptions = {}): Promise<Array<Node | undefined>> {
    return this.ask(asks.getNodes(ids), options);
  }

  /** Whether there is an edge of `label` from `from` to `to`. */
  hasEdge(from: NodeId, to: NodeId, label: string, options: CallOptions = {}): Promise<boolean> {
    return this.ask(asks.hasEdge(from, to, label), options);
  }

  /**
   * The nodes at the other end of `id`'s edges, once for each edge, in no set
   * order: of all that leave it, or of those that `options` say.
   *
   * ```ts
   * await graph.neighbors(alice, { label: "FOLLOWS" }); // whom she follows
   * await graph.neighbors(alice, { label: "FOLLOWS", direction: "in" }); // who follow her
   * ```
   */
  neighbors(id: NodeId, options: EdgeOptions & CallOptions = {}): Promise<NodeId[]> {
    return this.ask(asks.neighbors(id, options), options);
  }

  /** The edges {@link GraphReads.neighbors} takes, with their properties. */
  edges(id: NodeId, options: EdgeOptions & CallOptions = {}): Promise<Edge[]> {
    return this.ask(asks.edges(id, options), options);
  }

  /** How many edges {@link GraphReads.neighbors} takes. */
  degree(id: NodeId, options: EdgeOptions & CallOptions = {}): Promise<number> {
    return this.ask(asks.degree(id, options), options);
  }

  /**
   * The nodes that `steps`, one after another, lead to from `starts`, each
   * once, in no set order. The shards pass the walk on among themselves, and
   * only where it ends crosses to JavaScript.
   */
  traverse(
    starts: readonly NodeId[],
    steps: readonly EdgeOptions[],
    options: CallOptions = {},
  ): Promise<NodeId[]> {
    return this.ask(asks.traverse(starts, steps), options);
  }

  /**
   * One of the shortest paths from one node to another: its nodes, both ends
   * among them, and the edges between them. `undefined` if none leads there.
   *
   * It takes edges of any label, along them, unless `options` say otherwise:
   *
   * ```ts
   * const path = await graph.shortestPath(alice, bob, { label: "KNOWS", direction: "both" });
   * path?.nodes.map((node) => node.properties.name); // ["Alice", "Carol", "Bob"]
   * ```
   */
  shortestPath(
    from: NodeId,
    to: NodeId,
    options: EdgeOptions & CallOptions = {},
  ): Promise<Path | undefined> {
    return this.ask(asks.shortestPath(from, to, options), options);
  }
}

/** What can be read of a graph and changed in it. */
export abstract class GraphChanges extends GraphReads {
  /**
   * Adds a node:
   *
   * ```ts
   * const alice = await graph.addNode({ labels: ["Person"], properties: { name: "Alice" } });
   * ```
   */
  addNode(node: NewNode = {}, options: CallOptions = {}): Promise<NodeId> {
    return this.ask(asks.addNode(node), options);
  }

  /**
   * Removes the node `id` and every edge at it, returning whether there was
   * one. Its id is never used again. What a map keeps under it is not the
   * graph's, and stays.
   *
   * All of it goes at once, but for a node of more than 16,384 edges, which
   * loses some first: others may find it with the rest, and if the call fails
   * part way the rest stays, for another call to remove.
   */
  removeNode(id: NodeId, options: CallOptions = {}): Promise<boolean> {
    return this.ask(asks.removeNode(id), options);
  }

  /**
   * Makes two nodes one, returning whether there were both. `keep` gets the
   * edges of `other`, its labels, and the properties that `keep` lacks; `other`
   * is gone then. An edge between the two goes too.
   *
   * ```ts
   * // One person signed up twice.
   * await graph.mergeNodes(alice, aliceAgain);
   * ```
   *
   * All of it is done at once, but for a node of more than 16,384 edges, some
   * of which are moved first: others may find it with the rest, and if the call
   * fails part way another one goes on from there.
   */
  mergeNodes(keep: NodeId, other: NodeId, options: CallOptions = {}): Promise<boolean> {
    return this.ask(asks.mergeNodes(keep, other), options);
  }

  /**
   * Gives the node `id` each of `properties`, in place of any value it had:
   * `null` takes the property away. Its other properties stay.
   */
  setProperties(id: NodeId, properties: Properties, options: CallOptions = {}): Promise<void> {
    return this.ask(asks.setProperties(id, properties), options);
  }

  /** Gives the node `id` those of `labels` that it does not have. */
  addLabels(id: NodeId, labels: readonly string[], options: CallOptions = {}): Promise<void> {
    return this.ask(asks.addLabels(id, labels), options);
  }

  /** Takes those of `labels` that the node `id` has away from it. */
  removeLabels(id: NodeId, labels: readonly string[], options: CallOptions = {}): Promise<void> {
    return this.ask(asks.removeLabels(id, labels), options);
  }

  /**
   * Adds an edge from `from` to `to`, beside any there are already.
   *
   * With `acyclic`, only where that closes no cycle of edges of `label`:
   * otherwise it fails as `"constraint-violation"`.
   *
   * ```js
   * await graph.addEdge(folder, inner, "CONTAINS", {}, { acyclic: true });
   * ```
   */
  addEdge(
    from: NodeId,
    to: NodeId,
    label: string,
    properties: Properties = {},
    options: NewEdgeOptions & CallOptions = {},
  ): Promise<void> {
    return this.ask(asks.addEdge(from, to, label, properties, options), options);
  }

  /** Removes every edge of `label` from `from` to `to`, returning how many there were. */
  removeEdges(from: NodeId, to: NodeId, label: string, options: CallOptions = {}): Promise<number> {
    return this.ask(asks.removeEdges(from, to, label), options);
  }
}

/**
 * The graph of a space: nodes with labels and properties, and directed
 * edges between them, each with a label and properties, on however many
 * shards.
 *
 * It is the graph that {@link Space.gql} queries, by the same names, and
 * each method is one small query: it sees the graph as of one moment, and
 * makes all of its change or none. Reads find nothing at a node that is not
 * there, and changes to it fail as `"node-not-found"`.
 */
export class Graph extends GraphChanges {
  readonly #native: native.Graph;
  readonly #calls: Traced;

  readonly #within: Within;

  /** @internal */
  constructor(graph: native.Graph, calls: Traced, within: Within = asks.all) {
    super();
    this.#native = graph;
    this.#calls = calls;
    this.#within = within;
  }

  /** @internal */
  protected override async ask<T>(ask: Ask<T>, options: CallOptions): Promise<T> {
    const { frame, read } = this.#within(ask);
    return read(await this.#calls.ask(ask.frame, (id) => this.#native.query(id, frame), options));
  }

  /**
   * A part of the graph: the nodes and edges that `options` choose, by label
   * and by their properties, or all of either. An edge is in it only if both of
   * its ends are.
   *
   * ```ts
   * const open = graph.subGraph({
   *   nodes: { Person: { public: true }, Post: {} },
   *   edges: ["FOLLOWS", "WROTE"],
   * });
   * await open.neighbors(alice, { label: "FOLLOWS" }); // those who are public
   * ```
   *
   * It is read and changed as if nothing else were there. What would leave
   * something outside of it, as a new node that it does not choose, fails as
   * `"constraint-violation"`. Only a node that is removed, or made one with
   * another, takes edges with it that are outside.
   *
   * It copies nothing, and follows what others change. A part of a part has what
   * both choose.
   */
  subGraph(options: SubGraphOptions): SubGraph {
    return new SubGraph(this.#native, this.#calls, asks.part(this.#within, options));
  }

  /**
   * The graph as it is now, for reads that must agree with each other.
   *
   * Now is a millisecond on this client's clock. A change made after this,
   * but which its shard stamps no later, is seen, by every read of the
   * snapshot alike: one within the millisecond, or one that comes to a
   * Byzantine fault tolerant shard, whose time trails the clocks of its
   * replicas, before the snapshot is first read there.
   */
  snapshot(): Snapshot {
    return new Snapshot(returned(() => this.#native.snapshot()), this.#calls, this.#within);
  }
}

/** A part of a space's graph, as {@link Graph.subGraph} chose it. */
export class SubGraph extends Graph {
  /** What it answers `query`, as {@link Space.gql} does: nothing else is found or changed. */
  gql(query: string, parameters: Properties = {}, options: CallOptions = {}): Promise<QueryResult> {
    return this.ask(asks.gql(query, parameters), options);
  }

  /** The same in SQL, as {@link Space.sql} has it. */
  sql(
    query: string,
    parameters: readonly QueryParameter[] = [],
    options: CallOptions = {},
  ): Promise<QueryResult> {
    return this.ask(asks.sql(query, parameters), options);
  }
}

/**
 * What a space shows of its graph: all of it to the program, and to a user of
 * the program what they were granted ({@link Space.forUser}).
 */
export class SpaceView {
  readonly #native: native.Graph;
  readonly #calls: Traced;

  /** @internal */
  constructor(graph: native.Graph, calls: Traced) {
    this.#native = graph;
    this.#calls = calls;
  }

  /** The space's graph. */
  get graph(): Graph {
    return new Graph(this.#native, this.#calls);
  }

  /** Queries whose answers are told again whenever they change: see {@link Live}. */
  get live(): LiveView {
    return new LiveView(this.#calls.calls, this.#native);
  }

  /** Queries whose answers come row by row, however long they are: see {@link RowStream}. */
  get stream(): StreamView {
    return new StreamView(this.#native, this.#calls);
  }

  /**
   * What the space's graph answers `query`, in GQL (ISO/IEC 39075),
   * whose parameters `$name` are the values of `parameters`:
   *
   * ```ts
   * const query = "MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name";
   * const { rows } = await db.gql(query, { age: 30 });
   * rows; // [{ name: "Alice" }, ...]
   * ```
   *
   * It sees the graph as of one moment, whichever shards hold it. One that
   * changes the graph (`INSERT`, `MERGE`, `SET`, `REMOVE`, `DELETE`) makes all
   * its changes at one moment, or none. Give what comes from outside as a
   * parameter, never as a part of `query`. A query that is not valid or not
   * supported fails as `"invalid-argument"`, and one that fails over the
   * values it finds as `"query-failed"`.
   */
  async gql(
    query: string,
    parameters: Readonly<Record<string, QueryParameter>> = {},
    options: CallOptions = {},
  ): Promise<QueryResult> {
    return this.#ask(asks.gql(query, parameters), options);
  }

  /**
   * The same in SQL, whose parameters `$1`, `$2`, … are `parameters` in order:
   *
   * ```ts
   * const result = await db.sql("SELECT name FROM person WHERE age > $1", [30]);
   * ```
   *
   * Each label is a table: one of nodes has their properties as its columns,
   * and one of edges has `id`, `src` and `dst` too. It answers, changes the
   * graph and fails as {@link Space.gql} does.
   */
  async sql(
    query: string,
    parameters: readonly QueryParameter[] = [],
    options: CallOptions = {},
  ): Promise<QueryResult> {
    return this.#ask(asks.sql(query, parameters), options);
  }

  async #ask<T>({ frame, read }: Ask<T>, options: CallOptions): Promise<T> {
    return read(await this.#calls.ask(frame, (id) => this.#native.query(id, frame), options));
  }
}

/**
 * A space's graph as of one moment, whichever shards hold it.
 *
 * Its reads agree with each other: a change made meanwhile is seen by all of
 * them or by none. A shard remembers its graph a while back only, so take
 * one, read, and drop it: later reads fail as `"snapshot-expired"`, and a new
 * snapshot may do.
 */
export class Snapshot extends GraphReads {
  readonly #native: native.Snapshot;
  readonly #calls: Traced;

  readonly #within: Within;

  /** @internal */
  constructor(snapshot: native.Snapshot, calls: Traced, within: Within) {
    super();
    this.#native = snapshot;
    this.#calls = calls;
    this.#within = within;
  }

  /** @internal */
  protected override async ask<T>(ask: Ask<T>, options: CallOptions): Promise<T> {
    const { frame, read } = this.#within(ask);
    return read(await this.#calls.ask(ask.frame, (id) => this.#native.query(id, frame), options));
  }

  /**
   * What the graph as it was answers `query`, as {@link Space.gql} does. One
   * that changes the graph fails as `"invalid-argument"`.
   */
  gql(query: string, parameters: Properties = {}, options: CallOptions = {}): Promise<QueryResult> {
    return this.ask(asks.gql(query, parameters), options);
  }

  /** The same in SQL, as {@link Space.sql} has it. */
  sql(
    query: string,
    parameters: readonly QueryParameter[] = [],
    options: CallOptions = {},
  ): Promise<QueryResult> {
    return this.ask(asks.sql(query, parameters), options);
  }
}
