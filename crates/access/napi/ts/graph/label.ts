/** What a graph's nodes and edges are told apart by, each a number. */

import type { Fixed } from "@oleaph/data";

import type { Direction } from "./wire.ts";

/** How many labels of a kind, or properties, there may be. */
const IDS = 2 ** 16;

function numbered(id: number): number {
  if (!Number.isInteger(id) || id < 0 || id >= IDS) {
    throw new RangeError(`${id} is no integer from 0 to ${IDS - 1}`);
  }
  return id;
}

/** A label nodes may have, as `new NodeLabel(0)` for people. */
export class NodeLabel {
  readonly id: number;
  /** Tells it from other numbers with a name. */
  declare private readonly nodeLabel: never;

  constructor(id: number) {
    this.id = numbered(id);
  }
}

/**
 * A label edges have. `new EdgeLabel(0)` is one whose edges carry nothing,
 * and `new EdgeLabel(1, fixed.f32)` one whose edges each carry a float.
 */
export class EdgeLabel<V = undefined> {
  readonly id: number;
  /** The type of what its edges carry, if they do. */
  readonly value: Fixed<V> | undefined;
  declare private readonly edgeLabel: never;

  constructor(id: number, value?: Fixed<V>) {
    this.id = numbered(id);
    this.value = value;
  }
}

/** Something nodes may have a value of, as `new Property(0, fixed.u32)`. */
export class Property<V> {
  readonly id: number;
  readonly value: Fixed<V>;
  declare private readonly property: never;

  constructor(id: number, value: Fixed<V>) {
    this.id = numbered(id);
    this.value = value;
  }
}

/** One hop of a walk: the edges it follows from each node it comes to. */
export type Step = { readonly label: AnyEdgeLabel; readonly direction: Direction };

/** An edge label, whatever its edges carry. */
export type AnyEdgeLabel = Pick<EdgeLabel<unknown>, "id">;
