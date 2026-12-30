/** What names a node of a space's graph. */

declare const node: unique symbol;

/**
 * A node of a space's graph: the partition it lives in and its number
 * there. It never changes while the node lives.
 *
 * It is a plain number, so a `Set` or a `Map` of nodes works as one of
 * numbers does, and nodes sort by partition, then by number. As a key it is
 * `t.nodeId`: what a program keeps about its nodes is a map of them.
 */
export type NodeId = number & { readonly [node]: true };

/**
 * How many nodes a partition may number, and how many partitions there may
 * be: a number holds the product of the two exactly.
 */
const INDICES = 2 ** 32;
const PARTITIONS = 2 ** 21;

const within = (value: number, end: number) =>
  Number.isInteger(value) && value >= 0 && value < end;

/** Whether there may be a node `index` of partition `partition`. */
const exists = (partition: number, index: number) =>
  within(partition, PARTITIONS) && within(index, INDICES);

/** Node `index` of partition `partition`. */
function at(partition: number, index: number): NodeId {
  if (!exists(partition, index)) {
    throw new RangeError(`there is no node ${partition}:${index}`);
  }
  return (partition * INDICES + index) as NodeId;
}

/** The partition `id` lives in. */
const partition = (id: NodeId): number => Math.floor(id / INDICES);

/** The number of `id` in its partition. */
const index = (id: NodeId): number => id % INDICES;

export const NodeId = { at, exists, partition, index } as const;
