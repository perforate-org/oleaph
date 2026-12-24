/**
 * A namespace's graph, read and changed under the names `oleaph-sdk` and
 * `lara-graph` give the same operations.
 */

import type { NodeId } from "@oleaph/data";
import { type Reader, Writer } from "@oleaph/data/wire";

import type * as native from "../native/binding.cjs";
import type { Calls } from "./calls.ts";
import { returned } from "./error.ts";
import { type AnyEdgeLabel, type EdgeLabel, NodeLabel, type Property, type Step } from "./graph/label.ts";
import {
  carried,
  neighborsFound,
  propertyFound,
  putAlong,
  putProperty,
  Reads,
} from "./graph/reads.ts";
import {
  Change,
  counted,
  did,
  Did,
  type Direction,
  expect,
  maybe,
  putStep,
  putType,
  putValue,
} from "./graph/wire.ts";

/** The kinds of label a name may be of, as `driver/src/query.rs` reads them. */
const Labels = { nodes: 0, edges: 1 } as const;

/** What a node added starts with. */
export type NodeStart = {
  /** Its labels, in any order, repeats counted once. */
  labels?: readonly NodeLabel[];
  /**
   * The nodes its edges will lead to or from. No edge is added: the node
   * goes on the shard that holds the most of them, where edges between them
   * are the cheapest, since an edge between two shards takes a transaction.
   */
  near?: readonly NodeId[];
};

/**
 * The graph of a namespace: nodes and labeled, directed edges between them,
 * on however many shards.
 *
 * Each method asks the shards that hold the nodes, in one round trip unless
 * it says otherwise. One that reads a node reads it as its shard applied it
 * last; {@link Graph.snapshot} reads many as of one moment. A node that is
 * not there fails the call as `"node-not-found"`.
 */
export class Graph extends Reads {
  readonly #native: native.Namespace;
  readonly #calls: Calls;

  /** @internal */
  constructor(namespace: native.Namespace, calls: Calls) {
    super();
    this.#native = namespace;
    this.#calls = calls;
  }

  protected override find(asked: Writer): Promise<Reader> {
    return this.#calls.read((id) => this.#native.readGraph(id, asked.frame));
  }

  /** What the one change `asked` lays out did. */
  #change(asked: Writer): Promise<Reader> {
    return this.#calls.read((id) => this.#native.changeGraph(id, asked.frame));
  }

  /** Adds a node. */
  async addNode({ labels = [], near = [] }: NodeStart = {}): Promise<NodeId> {
    const { frame } = counted(labels, (out, label) => out.short(label.id), near);
    const added = await this.#calls.read((id) => this.#native.addNode(id, frame));
    return expect(added, Did.added).node();
  }

  /**
   * Removes `node` with its labels, its properties and every edge at it.
   *
   * It goes at once, wherever its edges lead: one round trip when one shard
   * holds all of their nodes, one transaction across the shards otherwise.
   * Only a node of more than 16,384 edges loses some first, in transactions
   * of their own: if this fails part way the rest stay, for another call to
   * remove. A node once removed never comes back, nor does its id. What a
   * `Map` keeps under it is not the graph's, and stays.
   */
  async removeNode(node: NodeId): Promise<void> {
    expect(await this.#change(new Writer().byte(Change.removeNode).node(node)), Did.removed);
  }

  /**
   * Adds an edge from `a` to `b`, alongside any there is already: one round
   * trip when one shard holds both, one transaction across the two
   * otherwise.
   */
  async addEdge(a: NodeId, b: NodeId, label: EdgeLabel): Promise<void> {
    expect(await this.#change(putEdge("addEdge", a, b, label)), Did.linked);
  }

  /**
   * Adds an edge from `a` to `b` that carries `value`, as
   * {@link Graph.addEdge} adds one that carries none.
   *
   * The edges of a label all carry values of one type, or all none: fails as
   * `"type-mismatch"` when there are others.
   */
  async addEdgeWithValue<V>(a: NodeId, b: NodeId, label: EdgeLabel<V>, value: V): Promise<void> {
    const edge = putEdge("addEdgeWithValue", a, b, label);
    const asked = putValue(edge, carried(label), value, "edge");
    expect(await this.#change(asked), Did.linked);
  }

  /**
   * Removes one edge from `a` to `b`, returning whether there was one, as
   * {@link Graph.addEdge} adds one. Of several, it removes one that carries
   * the least value, by its bytes.
   */
  async removeEdge(a: NodeId, b: NodeId, label: AnyEdgeLabel): Promise<boolean> {
    return did(await this.#change(putEdge("removeEdge", a, b, label)), Did.unlinked);
  }

  /**
   * Gives `node` `value` under `property`, in place of any it had. The
   * values of a property are all of one type: fails as `"type-mismatch"` when
   * there are others.
   */
  async setProperty<V>(node: NodeId, property: Property<V>, value: V): Promise<void> {
    const at = putOwn("setProperty", node, property);
    expect(await this.#change(putValue(at, property.value, value, "node")), Did.valued);
  }

  /** Takes away what `node` has under `property`, returning what it was. */
  async removeProperty<V>(node: NodeId, property: Property<V>): Promise<V | undefined> {
    const at = putOwn("removeProperty", node, property);
    const was = expect(await this.#change(putType(at, property.value)), Did.valued);
    return maybe(was, property.value, "node");
  }

  /** Gives `node` `label`, returning whether it is new to it. */
  async addNodeLabel(node: NodeId, label: NodeLabel): Promise<boolean> {
    return did(await this.#change(putOwn("addNodeLabel", node, label)), Did.labeled);
  }

  /** Takes `label` away from `node`, returning whether it had it. */
  async removeNodeLabel(node: NodeId, label: NodeLabel): Promise<boolean> {
    return did(await this.#change(putOwn("removeNodeLabel", node, label)), Did.unlabeled);
  }

  /**
   * Calls `label` what queries (`Namespace.gql`) are to know it by: one
   * round trip when it is called so already, two otherwise. A name is for
   * good: fails as `"already-exists"` when the label has another, or another label
   * has the name. A label below 32,768 may have one; the others are for
   * the names that queries themselves add.
   */
  async nameLabel(label: NodeLabel | EdgeLabel<unknown>, name: string): Promise<void> {
    const kind = label instanceof NodeLabel ? Labels.nodes : Labels.edges;
    const { frame } = new Writer().byte(kind).short(label.id).text(name);
    await this.#calls.answer((id) => this.#native.nameLabel(id, frame));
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
    return new Snapshot(returned(() => this.#native.snapshot()), this.#calls);
  }
}

/**
 * A namespace's graph as of one moment, whichever shards hold it.
 *
 * Its reads agree with each other: an edge added or removed meanwhile is
 * seen by all of them or by none. A shard remembers its graph a while back
 * only, so take one, read, and drop it: later reads fail as `"snapshot-expired"`,
 * and a new snapshot may do.
 */
export class Snapshot extends Reads {
  readonly #native: native.Snapshot;
  readonly #calls: Calls;

  /** @internal */
  constructor(snapshot: native.Snapshot, calls: Calls) {
    super();
    this.#native = snapshot;
    this.#calls = calls;
  }

  protected override find(asked: Writer): Promise<Reader> {
    return this.#calls.read((id) => this.#native.read(id, asked.frame));
  }

  /**
   * What `neighborsDirected` finds of each of `nodes`, in their order: every
   * shard that holds some is asked at once.
   */
  async neighborsEach(
    nodes: readonly NodeId[],
    label: AnyEdgeLabel,
    direction: Direction,
  ): Promise<NodeId[][]> {
    const asked = nodes.reduce(
      (out, node) => putAlong(out, "neighbors", node, label, direction),
      new Writer(),
    );
    const found = await this.find(asked);
    return nodes.map(() => neighborsFound(found));
  }

  /**
   * What `property` finds of each of `nodes`, in their order: every shard
   * that holds some is asked at once.
   */
  async propertyEach<V>(
    nodes: readonly NodeId[],
    property: Property<V>,
  ): Promise<Array<V | undefined>> {
    const asked = nodes.reduce((out, node) => putProperty(out, node, property), new Writer());
    const found = await this.find(asked);
    return nodes.map(() => propertyFound(found, property));
  }

  /**
   * The nodes that both `a` and `b` have edges of `label` to in `direction`,
   * each once, in ascending order.
   */
  async commonNeighbors(
    a: NodeId,
    b: NodeId,
    label: AnyEdgeLabel,
    direction: Direction,
  ): Promise<NodeId[]> {
    const [ofA, ofB] = await this.neighborsEach([a, b], label, direction);
    const those = new Set(ofB);
    return [...new Set(ofA)].filter((node) => those.has(node)).sort((one, two) => one - two);
  }

  /**
   * The nodes that `steps` lead to from `starts`, hop by hop, each once, in
   * ascending order. Each hop asks every shard that holds some of the nodes
   * reached at once, and only the last crosses to JavaScript.
   */
  async follow(starts: readonly NodeId[], steps: readonly Step[]): Promise<NodeId[]> {
    const hop = (out: Writer, step: Step) => putStep(out, step.label.id, step.direction);
    const { frame } = counted(steps, hop, starts);
    return neighborsFound(await this.#calls.read((id) => this.#native.follow(id, frame)));
  }
}

/** Lays out a change to the edges of `label` from `a` to `b`. */
function putEdge(
  change: "addEdge" | "addEdgeWithValue" | "removeEdge",
  a: NodeId,
  b: NodeId,
  label: AnyEdgeLabel,
): Writer {
  return new Writer().byte(Change[change]).node(a).short(label.id).node(b);
}

/** Lays out a change to what `node` has of its own, a label or a property. */
function putOwn(
  change: "setProperty" | "removeProperty" | "addNodeLabel" | "removeNodeLabel",
  node: NodeId,
  { id }: { readonly id: number },
): Writer {
  return new Writer().byte(Change[change]).node(node).short(id);
}
