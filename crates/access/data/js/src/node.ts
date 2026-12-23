/** What names a node of a namespace's graph. */

declare const node: unique symbol;

/**
 * A node of a namespace's graph: the partition it lives in and its number
 * there. It never changes while the node lives.
 *
 * It is a plain number, so a `Set` or a `Map` of nodes works as one of
 * numbers does, and nodes sort by partition, then by number. As a key it is
 * `keys.node`: what a program keeps about its nodes is a map of them.
 */
export type NodeId = number & { readonly [node]: true };

/** How many nodes a partition may number, and how many partitions there are. */
const INDICES = 2 ** 32;
const PARTITIONS = 2 ** 16;

const within = (value: number, end: number) =>
  Number.isInteger(value) && value >= 0 && value < end;

/** Node `index` of partition `partition`. */
function at(partition: number, index: number): NodeId {
  if (!within(partition, PARTITIONS) || !within(index, INDICES)) {
    throw new RangeError(`there is no node ${partition}:${index}`);
  }
  return (partition * INDICES + index) as NodeId;
}

/** The partition `id` lives in. */
const partition = (id: NodeId): number => Math.floor(id / INDICES);

/** The number of `id` in its partition. */
const index = (id: NodeId): number => id % INDICES;

export const NodeId = { at, partition, index } as const;
