// The nodes of a cluster, as one of them sees them.
import type { Fare, Member, Overview, Shard } from "./api";
import { counted, type Health, isRegistryStuck } from "./spaces";

/** A node, and what is known of how it fares. */
export interface Node {
  readonly id: string;
  /** Nothing, for one that this node only knows the number of. */
  readonly addr: string | null;
  /** Whether it is the one that tells. */
  readonly here: boolean;
  readonly standing: "answering" | "silent" | "unasked";
  /** When what is known of it was so. */
  readonly asOf: number | null;
  readonly fare: Fare | null;
}

/** Every node that `seen` knows of, in the order of their numbers. */
export function nodesOf(seen: Overview): readonly Node[] {
  const { node, others, asOf } = seen;
  const known: Node[] = [
    { id: node.id, addr: node.peer.split(",")[0], here: true, standing: "answering", asOf, fare: seen },
    ...others.map(({ id, addr, standing, last, fare }) => ({ id, addr, here: false, standing, asOf: last, fare })),
  ];
  const ids = new Set(known.map(({ id }) => id));
  const placed = new Set(seen.cluster?.shards.flatMap(({ nodes }) => nodes));
  const unknown = [...placed]
    .filter((id) => !ids.has(id))
    .map((id): Node => ({ id, addr: null, here: false, standing: "unasked", asOf: null, fare: null }));
  return [...known, ...unknown].sort((one, other) => one.id.localeCompare(other.id, "en", { numeric: true }));
}

/** Whether `node` answers, in a word. */
export function answers({ standing }: Pick<Node, "standing">): Health {
  switch (standing) {
    case "answering":
      return { tone: "ok", word: "Responding" };
    case "silent":
      return { tone: "bad", word: "No response" };
    case "unasked":
      return { tone: "none", word: "Not asked yet" };
  }
}

/** The nodes that did not answer when they were asked last. */
export function silentOf(seen: Overview): ReadonlySet<string> {
  return new Set(seen.others.filter(({ standing }) => standing === "silent").map(({ id }) => id));
}

/** `span`, in milliseconds, in the largest unit that it fills. */
export function lasting(span: number): string {
  const units = [
    [86_400_000, "day"],
    [3_600_000, "hour"],
    [60_000, "minute"],
  ] as const;
  const [size, unit] = units.find(([long]) => span >= long) ?? [1000, "second"];
  const count = Math.max(Math.floor(span / size), 1);
  return `${count} ${unit}${count === 1 ? "" : "s"}`;
}

/** What a shard still bears once some of its nodes are silent. */
export type Spare =
  /** So many more may stop. */
  | { readonly state: "running"; readonly more: number }
  | { readonly state: "stopped" };

/** What `shard` still bears while the nodes `silent` do not answer. */
export function spareOf({ members, replica }: Shard, silent: ReadonlySet<string>): Spare {
  const voters = members.filter(({ votes }) => votes === "voter");
  const bears = replica.assurance === "bft" ? replica.tolerates : Math.floor((voters.length - 1) / 2);
  const more = bears - voters.filter(({ id }) => silent.has(id)).length;
  return more < 0 ? { state: "stopped" } : { state: "running", more };
}

/** The entries that `id` lacks of the shard where it lacks the most, if a leader that answers says. */
export function lagOf(seen: Overview, id: string): number | null {
  const told = nodesOf(seen).filter(({ standing }) => standing === "answering");
  const seats: readonly Member[] = told.flatMap(({ fare }) => fare?.shards.flatMap(({ members }) => members) ?? []);
  const lags = seats.flatMap((seat) => (seat.id === id && seat.behind !== null ? [seat.behind] : []));
  return lags.length === 0 ? null : Math.max(...lags);
}

export interface Told {
  readonly label: string;
  readonly value: string;
}

/** What an operator has to know before anything else: what is wrong, and what follows from it. */
export interface Trouble {
  readonly tone: "warn" | "bad";
  readonly title: string;
  readonly facts: readonly Told[];
}

/** Whether reads and writes go on, in the words of `value`. */
export const serving = (value: string): Told => ({ label: "Reads and writes", value });

/** The nodes `ids`, in words. */
function named(ids: readonly string[]): string {
  return ids.length === 1 ? `node ${ids[0]}` : `nodes ${ids.slice(0, -1).join(", ")} and ${ids.at(-1)}`;
}

/** What is so while a shard waits for the nodes `ids`. */
export function waiting(which: string, ids: readonly string[]): readonly Told[] {
  const sorted = [...new Set(ids)].sort((one, other) => one.localeCompare(other, "en", { numeric: true }));
  return [
    serving(which),
    { label: "Written data", value: "Kept" },
    { label: "Check", value: `Power and network of ${named(sorted)}` },
  ];
}

/** What it means for `shards` that some nodes of `seen` are silent: nothing while all answer. */
export function troubleOf(seen: Overview, shards: readonly Shard[]): Trouble | null {
  const silent = silentOf(seen);
  const away = seen.others.filter(
    ({ id }) => silent.has(id) && shards.some(({ members }) => members.some((member) => member.id === id)),
  );
  if (away.length === 0) {
    return null;
  }
  const names = away.map(({ id }) => id);
  const since = away.map(({ last }) => last).filter((last) => last !== null);
  const long = since.length < away.length ? "" : ` for ${lasting(seen.asOf - Math.max(...since))}`;
  const who = named(names);
  const title = `${who[0].toUpperCase()}${who.slice(1)} ${away.length === 1 ? "has" : "have"} not responded${long}`;
  const spares = shards.map((shard) => spareOf(shard, silent));
  const stopped = spares.filter(({ state }) => state === "stopped").length;
  if (stopped > 0) {
    const which = stopped === shards.length ? "Waiting" : `Waiting on ${stopped} of ${shards.length} shards`;
    // What this node cannot reach may be its own fault.
    return { tone: "bad", title, facts: waiting(which, [seen.node.id, ...names]) };
  }
  const least = Math.min(...spares.map((spare) => (spare.state === "running" ? spare.more : 0)));
  return { tone: "warn", title, facts: [serving("Running"), { label: "Can still lose", value: counted(least, "node") }] };
}

/** What it means that the cluster's registry has no leader: nothing while it has one. */
export function registryTrouble(seen: Overview): Trouble | null {
  return isRegistryStuck(seen)
    ? {
        tone: "warn",
        title: "The registry has no leader",
        facts: [serving("Running"), { label: "Changes to spaces, shards and nodes", value: "Waiting" }],
      }
    : null;
}
