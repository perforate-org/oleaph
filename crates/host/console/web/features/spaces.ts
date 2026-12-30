// The spaces of a cluster, as one node sees them.
import type { Cft, Overview, Shard } from "./api";

export type Tone = "ok" | "warn" | "bad" | "none";

export interface Space {
  readonly id: string;
  readonly name: string;
  readonly assurance: "cft" | "bft";
  /** Those of its shards the node holds a replica of. */
  readonly held: readonly Shard[];
  /** How many it has in all, if the node knows. */
  readonly shards: number | null;
  /** The nodes that hold one of them. */
  readonly nodes: number;
}

/** The shard that holds what the cluster knows of itself, and no space's data. */
const REGISTRY = "0";

/** Whether the shard `id` is it. */
export function isRegistry(id: string): boolean {
  return id === REGISTRY;
}

/** Whether the cluster's registry has no leader, as the node sees it. */
export function isRegistryStuck(seen: Overview): boolean {
  return seen.shards.some(
    ({ id, replica }) => isRegistry(id) && replica.assurance === "cft" && replica.leader === null,
  );
}

/** What `seen` says of each space, in the order of their names. */
export function spacesOf(seen: Overview): readonly Space[] {
  const named = new Map(seen.cluster?.spaces.map((space) => [space.id, space]));
  const kept = seen.shards.filter(({ id }) => !isRegistry(id));
  const ids = new Set([...named.keys(), ...kept.map(({ space }) => space)]);
  const all = [...ids].map((id): Space => {
    const held = kept.filter(({ space }) => space === id);
    const placed = seen.cluster?.shards.filter((shard) => shard.space === id && !isRegistry(shard.id));
    const nodes = new Set([
      ...(placed ?? []).flatMap((shard) => shard.nodes),
      ...held.flatMap(({ members }) => members.map((member) => member.id)),
    ]);
    return {
      id,
      name: named.get(id)?.name ?? `Space ${id}`,
      assurance: named.get(id)?.assurance ?? held[0]?.replica.assurance ?? "cft",
      held,
      shards: placed?.length ?? null,
      nodes: nodes.size,
    };
  });
  return all.sort((one, other) => one.name.localeCompare(other.name, "en"));
}

/** `count` of `noun`, in words. */
export function counted(count: number, noun: string, nouns = `${noun}s`): string {
  return `${count.toLocaleString("en-US")} ${count === 1 ? noun : nouns}`;
}

/** A space in a few words: how it is kept, and where. */
export function about(space: Space): string {
  return `${space.assurance.toUpperCase()} · ${counted(space.nodes, space.assurance === "bft" ? "member" : "node")}`;
}

export interface Health {
  readonly tone: Tone;
  readonly word: string;
}

/** How `shard` is, from its replica here. */
export function healthOf({ replica }: Shard): Health {
  if (replica.assurance === "bft") {
    return replica.standing === "abreast" ? { tone: "ok", word: "In step" } : { tone: "warn", word: "Catching up" };
  }
  if (replica.role === "stopped") {
    return { tone: "bad", word: "Stopped here" };
  }
  return replica.leader === null ? { tone: "bad", word: "No leader" } : { tone: "ok", word: "Running" };
}

/** The worst that `space` has, as the node sees it. */
export function healthOfAll(space: Space): Health {
  const each = space.held.map(healthOf);
  if (each.length === 0) {
    return { tone: "none", word: "Not on this node" };
  }
  const bad = each.filter(({ tone }) => tone === "bad").length;
  if (bad > 0) {
    return { tone: "bad", word: bad === each.length ? "Stopped" : "Partly stopped" };
  }
  return each.find(({ tone }) => tone === "warn") ?? { tone: "ok", word: "Running" };
}

/** Whether the node that saw `seen` keeps the apps of `space`: a BFT space has them on its own shards. */
export function keepsApps(seen: Overview, space: Space): boolean {
  return space.assurance === "bft" ? space.held.length > 0 : seen.cluster !== null;
}

/** The CFT replicas of `space` here. */
export function rafts(space: Space): readonly Cft[] {
  return space.held.flatMap(({ replica }) => (replica.assurance === "cft" ? [replica] : []));
}

const UNITS = ["B", "KiB", "MiB", "GiB", "TiB"] as const;

/** `bytes` as a number of the unit that fits it. */
export function sized(bytes: number): { readonly value: string; readonly unit: string } {
  const power = Math.min(Math.floor(Math.log2(Math.max(bytes, 1)) / 10), UNITS.length - 1);
  const value = bytes / 1024 ** power;
  return { value: value.toFixed(power === 0 || value >= 100 ? 0 : 1), unit: UNITS[power] };
}

/** `bytes` as text. */
export function size(bytes: number): string {
  const { value, unit } = sized(bytes);
  return `${value} ${unit}`;
}

/** `moment` as the clock on the wall shows it. */
export function clock(moment: number): string {
  return new Date(moment).toLocaleTimeString("en-GB");
}
