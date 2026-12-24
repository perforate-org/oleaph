/** The reads of a graph as it is now, and as it was, alike. */

import type { NodeId } from "@oleaph/data";

import type { Reader } from "../frame.ts";
import { Writer } from "../frame.ts";
import { type AnyEdgeLabel, type EdgeLabel, NodeLabel, type Property } from "./label.ts";
import { type Direction, expect, many, maybe, mistyped, putStep, Read } from "./wire.ts";

const readNode = (read: Reader): NodeId => read.node();

/** Lays out the read of `a`'s edges of `label` in `direction`. */
export function putAlong(
  out: Writer,
  read: "neighbors" | "edges" | "degree",
  a: NodeId,
  label: AnyEdgeLabel,
  direction: Direction,
): Writer {
  return putStep(out.byte(Read[read]).node(a), label.id, direction);
}

/** Lays out the read of what `node` has under `property`. */
export function putProperty(out: Writer, node: NodeId, property: Property<unknown>): Writer {
  return out.byte(Read.property).node(node).short(property.id);
}

/** The nodes that the read of a node's neighbors found. */
export function neighborsFound(read: Reader): NodeId[] {
  return many(expect(read, Read.neighbors), readNode);
}

/** The value that the read of `property` found. */
export function propertyFound<V>(read: Reader, property: Property<V>): V | undefined {
  return maybe(expect(read, Read.property), property.value, "node");
}

/** What can be read of one node, from one shard. */
export abstract class Reads {
  /** What the one read `asked` lays out finds. */
  protected abstract find(asked: Writer): Promise<Reader>;

  /**
   * The nodes `a`'s edges of `label` lead to:
   * {@link Reads.neighborsDirected} outgoing.
   */
  neighbors(a: NodeId, label: AnyEdgeLabel): Promise<NodeId[]> {
    return this.neighborsDirected(a, label, "outgoing");
  }

  /**
   * The nodes at the other end of `a`'s edges of `label` in `direction`,
   * once for each edge, in no set order.
   */
  async neighborsDirected(
    a: NodeId,
    label: AnyEdgeLabel,
    direction: Direction,
  ): Promise<NodeId[]> {
    const asked = putAlong(new Writer(), "neighbors", a, label, direction);
    return neighborsFound(await this.find(asked));
  }

  /**
   * The nodes {@link Reads.neighborsDirected} finds, each with what its edge
   * carries: `"type-mismatch"` when that is no `V`.
   */
  async edgesDirected<V>(
    a: NodeId,
    label: EdgeLabel<V>,
    direction: Direction,
  ): Promise<Array<[NodeId, V]>> {
    const type = carried(label);
    const asked = putAlong(new Writer(), "edges", a, label, direction);
    const found = expect(await this.find(asked), Read.edges);
    return many(found, (read) => {
      const b = read.node();
      const value = maybe(read, type, "edge");
      if (value === undefined) throw mistyped();
      return [b, value];
    });
  }

  /**
   * What an edge from `a` to `b` carries, if there is one: the least value,
   * by its bytes, of several.
   */
  async edgeValue<V>(a: NodeId, b: NodeId, label: EdgeLabel<V>): Promise<V | undefined> {
    const type = carried(label);
    const found = await this.#between(a, b, label);
    if (found.unsigned() === 0) return undefined;
    const value = maybe(found, type, "edge");
    if (value === undefined) throw mistyped();
    return value;
  }

  /** Whether there is an edge from `a` to `b`. */
  async containsEdge(a: NodeId, b: NodeId, label: AnyEdgeLabel): Promise<boolean> {
    return (await this.#between(a, b, label)).unsigned() > 0;
  }

  /** How many edges of `label` `a` has in `direction`. */
  async degree(a: NodeId, label: AnyEdgeLabel, direction: Direction): Promise<number> {
    const asked = putAlong(new Writer(), "degree", a, label, direction);
    return expect(await this.find(asked), Read.degree).unsigned();
  }

  /**
   * What `node` has under `property`, if anything: `"type-mismatch"` when it is no
   * `V`.
   */
  async property<V>(node: NodeId, property: Property<V>): Promise<V | undefined> {
    return propertyFound(await this.find(putProperty(new Writer(), node, property)), property);
  }

  /** `node`'s labels, ascending. */
  async nodeLabels(node: NodeId): Promise<NodeLabel[]> {
    const found = await this.find(new Writer().byte(Read.labels).node(node));
    return many(expect(found, Read.labels), (read) => new NodeLabel(read.short()));
  }

  /** Whether `node` has `label`. */
  async hasNodeLabel(node: NodeId, label: NodeLabel): Promise<boolean> {
    return (await this.nodeLabels(node)).some(({ id }) => id === label.id);
  }

  /** What each edge from `a` to `b` carries, the least first. */
  async #between(a: NodeId, b: NodeId, label: AnyEdgeLabel): Promise<Reader> {
    const asked = new Writer().byte(Read.between).node(a).short(label.id).node(b);
    return expect(await this.find(asked), Read.between);
  }
}

/** The type of what the edges of `label` carry. */
export function carried<V>(label: EdgeLabel<V>) {
  if (label.value === undefined) {
    throw new TypeError(`edges of label ${label.id} carry nothing`);
  }
  return label.value;
}
