/**
 * How reads and changes of a graph, and what they come to, lie as bytes: as
 * they travel between a client and a shard (`crates/disk/graph/src`, whose
 * `read.rs`, `change.rs`, `read/found.rs` and `partitions/answer.rs` say it).
 * `driver/src/graph.rs` is the other side.
 */

import type { Fixed, Kind, NodeId } from "@oleaph/data";
import { type Reader, Writer } from "@oleaph/data/wire";

import { OleaphError } from "../error.ts";

/** Which way edges are followed from a node: along them, or against. */
export type Direction = "outgoing" | "incoming";

const Way = { outgoing: 1, incoming: 2 } as const satisfies Record<Direction, number>;

/** The kinds of value, by the tag each lies as. */
const Kinds = { raw: 1, bool: 2, unsigned: 3, signed: 4, float: 5 } as const satisfies Record<
  Kind,
  number
>;

/** The reads of `GraphRead`. What each finds has the same tag. */
export const Read = { neighbors: 1, edges: 2, degree: 3, between: 4, property: 5, labels: 6 } as const;

/** The changes of `Change`. */
export const Change = {
  addEdge: 2,
  removeEdge: 3,
  setProperty: 5,
  removeProperty: 6,
  addNodeLabel: 7,
  removeNodeLabel: 8,
  addEdgeWithValue: 9,
  removeNode: 10,
} as const;

/** What a change did, as `Answer` says. */
export const Did = {
  added: 1,
  linked: 2,
  unlinked: 3,
  valued: 5,
  labeled: 6,
  unlabeled: 7,
  removed: 8,
} as const;

/** What says that a change did what it was for, or that a value follows. */
const YES = 1;

/** Which of a value's two spellings a frame holds: an edge's or a node's. */
export type Spelling = "edge" | "node";

/** A hop: the edges of a label, one way. */
export function putStep(out: Writer, label: number, direction: Direction): Writer {
  return out.short(label).byte(Way[direction]);
}

/** The type of a value. */
export function putType(out: Writer, type: Pick<Fixed<unknown>, "kind" | "width">): Writer {
  return out.byte(Kinds[type.kind]).byte(type.width);
}

/** A value, after its type. */
export function putValue<V>(out: Writer, type: Fixed<V>, value: V, as: Spelling): Writer {
  const bytes = as === "edge" ? type.toBytes(value) : type.toSortable(value);
  return putType(out, type).raw(bytes);
}

/** Many of what `put` lays out, after how many there are, then nodes. */
export function counted<T>(
  each: readonly T[],
  put: (out: Writer, one: T) => Writer,
  nodes: readonly NodeId[],
): Writer {
  const out = each.reduce(put, new Writer().unsigned(each.length));
  return nodes.reduce((frame, node) => frame.node(node), out);
}

/** Reads past `tag`, which says that the answer is to what was asked. */
export function expect(read: Reader, tag: number): Reader {
  const said = read.byte();
  if (said !== tag) {
    throw new OleaphError("internal", `answered as ${said}, not ${tag}`);
  }
  return read;
}

/** What `one` reads, as many times as the frame says. */
export function many<T>(read: Reader, one: (read: Reader) => T): T[] {
  const length = read.unsigned();
  const found = new Array<T>(length);
  for (let at = 0; at < length; at += 1) {
    found[at] = one(read);
  }
  return found;
}

/** Whether a change did what it was for. */
export function did(read: Reader, tag: number): boolean {
  return expect(read, tag).byte() === YES;
}

/** The value `read` is at, if there is one, as a `type`. */
export function maybe<V>(read: Reader, type: Fixed<V>, as: Spelling): V | undefined {
  if (read.byte() !== YES) {
    return undefined;
  }
  const [kind, width] = [read.byte(), read.byte()];
  // Raw bytes are what any value of the width is read as.
  if (width !== type.width || (type.kind !== "raw" && kind !== Kinds[type.kind])) {
    throw mistyped();
  }
  const bytes = read.raw(width);
  return as === "edge" ? type.fromBytes(bytes) : type.fromSortable(bytes);
}

/** What an edge carries is of another type than its label says, or nothing. */
export function mistyped(): OleaphError {
  return new OleaphError("type-mismatch", "its values there are of another type");
}
