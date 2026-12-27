// The shards of a cluster, from what each of its nodes says of those it holds.
import type { Cft, Overview, Shard, Stretch } from "./api";
import { nodesOf } from "./nodes";
import { healthOf, type Health, isRegistry } from "./spaces";

/** A shard, wherever it lives. */
export interface Placed {
  readonly id: string;
  readonly space: string;
  /** Nothing, if this node does not hold the registry that knows. */
  readonly keys: readonly Stretch[] | null;
  readonly nodes: readonly string[];
  /** What the node that knows it best says of it. */
  readonly told: { readonly by: string; readonly asOf: number; readonly shard: Shard } | null;
}

/** How well a replica knows its shard: its leader in the last term knows it best. */
function knows({ replica }: Shard): number {
  return replica.assurance === "bft" ? replica.height : replica.term * 2 + (replica.role === "leader" ? 1 : 0);
}

/** Every shard that `seen` knows of, in the order of their numbers. */
export function shardsOf(seen: Overview): readonly Placed[] {
  const told = nodesOf(seen).flatMap(({ id, standing, asOf, fare }) =>
    (fare?.shards ?? []).map((shard) => ({ by: id, fresh: standing === "answering", asOf: asOf ?? 0, shard })),
  );
  // One that is silent is believed only where no other knows the shard.
  told.sort((one, other) => Number(other.fresh) - Number(one.fresh) || knows(other.shard) - knows(one.shard));
  const best = (of: string) => told.find(({ shard }) => shard.id === of) ?? null;
  const placed = (seen.cluster?.shards ?? []).map((shard): Placed => ({ ...shard, told: best(shard.id) }));
  const ids = new Set(placed.map(({ id }) => id));
  const rest = [...new Set(told.map(({ shard }) => shard.id))]
    .filter((id) => !ids.has(id))
    .flatMap((id): Placed[] => {
      const known = best(id);
      return known === null
        ? []
        : [{ id, space: known.shard.space, keys: null, nodes: known.shard.members.map((member) => member.id), told: known }];
    });
  return [...placed, ...rest].sort((one, other) => one.id.localeCompare(other.id, "en", { numeric: true }));
}

/** How `placed` is, as far as anyone said. */
export function health({ told }: Placed): Health {
  return told === null ? { tone: "none", word: "Not known here" } : healthOf(told.shard);
}

/** What `placed` serves, if its leader is the one that said it. */
export function served({ told }: Placed): Cft["load"] | null {
  const replica = told?.shard.replica;
  return replica?.assurance === "cft" && replica.role === "leader" ? replica.load : null;
}

/** Who leads `placed`, in words. A committee's members take turns. */
export function leaderOf({ told }: Placed): string {
  const replica = told?.shard.replica;
  if (replica === undefined) {
    return "Not known";
  }
  if (replica.assurance === "bft") {
    return "In turns";
  }
  return replica.leader === null ? "Nobody" : `Node ${replica.leader}`;
}

/** The bytes that `placed` takes, if anyone said. */
export function bytesOf({ told }: Placed): number | null {
  const replica = told?.shard.replica;
  return replica?.assurance === "cft" ? replica.bytes : null;
}

/** `keys` in words. */
export function spanned(keys: readonly Stretch[]): string {
  const each = keys.map(({ from, until }) => {
    if (from === "") {
      return until === null ? "All" : `Before ${until}`;
    }
    return until === null ? `From ${from}` : `From ${from} to before ${until}`;
  });
  return each.length === 0 ? "None" : each.join(", ");
}

/** The shards of `seen` by the space they are of, without the registry. */
export function bySpace(seen: Overview): ReadonlyMap<string, readonly Placed[]> {
  const spaces = new Map<string, Placed[]>();
  for (const placed of shardsOf(seen).filter(({ id }) => !isRegistry(id))) {
    spaces.set(placed.space, [...(spaces.get(placed.space) ?? []), placed]);
  }
  return spaces;
}

/** The shard of `seen` that keeps track of the others, if the node knows of it. */
export function registryOf(seen: Overview): Placed | null {
  return shardsOf(seen).find(({ id }) => isRegistry(id)) ?? null;
}
