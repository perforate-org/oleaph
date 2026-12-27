// What the page's host answers the app, and what a node tells its console: the shapes of
// `oleaph_node::shown::overview`. An id is a decimal string, as a number does not hold them all.

export interface Overview extends Fare {
  /** When the node looked, in milliseconds since the Unix epoch. */
  readonly asOf: number;
  readonly node: Me;
  /** The other nodes of its shards, which it asks every ten seconds. */
  readonly others: readonly Other[];
  /** What the node's replica of the meta shard knows: nothing if it holds none. */
  readonly cluster: Cluster | null;
}

/** How a node fares, as it says itself. */
export interface Fare {
  readonly version: string;
  readonly started: number;
  /** Bytes of the disk that it keeps its files on, if its system tells. */
  readonly room: { readonly free: number; readonly total: number } | null;
  /** The shards it holds a replica of. */
  readonly shards: readonly Shard[];
}

/** Another node, and what came of asking it. */
export interface Other {
  readonly id: string;
  readonly addr: string;
  readonly standing: "unasked" | "answering" | "silent";
  /** When it answered last. */
  readonly last: number | null;
  /** What it said then: nothing, if it tells its own cluster only. */
  readonly fare: Fare | null;
}

export interface Me {
  readonly id: string;
  /** Where other nodes and native clients reach it, and the key they know it by. */
  readonly peer: string;
  /** Where the node takes the requests of each protocol that it does. */
  readonly doors: { readonly [by in "http" | "https" | "redis" | "postgres" | "s3"]?: string };
}

export interface Shard {
  readonly id: string;
  readonly space: string;
  readonly members: readonly Member[];
  readonly replica: Cft | Bft;
}

export interface Member {
  readonly id: string;
  readonly addr: string;
  readonly votes: "voter" | "learner";
  /** How many committed entries it lacks, as the leader heard: no other node knows. */
  readonly behind: number | null;
  /** The votes it gave in its committee's epoch so far. */
  readonly given: number | null;
}

export interface Cft {
  readonly assurance: "cft";
  readonly role: "learner" | "follower" | "candidate" | "leader" | "stopped";
  readonly term: number;
  /** Nobody, while no majority elected one. */
  readonly leader: string | null;
  readonly last: number | null;
  readonly applied: number | null;
  readonly bytes: number | null;
  /** What it served a second as the leader, over the last ten seconds. */
  readonly load: { readonly reads: number; readonly writes: number; readonly bytes: number };
}

export interface Bft {
  readonly assurance: "bft";
  readonly epoch: number;
  readonly height: number;
  readonly standing: "abreast" | "behind";
  /** How many members may fail while the others go on. */
  readonly tolerates: number;
  /** When the epoch began. */
  readonly since: number | null;
}

/** A span of keys, as bytes escaped to ASCII. */
export interface Stretch {
  readonly from: string;
  /** The first key past it: nothing if it goes on to the last. */
  readonly until: string | null;
}

export interface Cluster {
  readonly spaces: readonly { readonly id: string; readonly name: string; readonly assurance: "cft" | "bft" }[];
  readonly shards: readonly { readonly id: string; readonly space: string; readonly keys: readonly Stretch[]; readonly nodes: readonly string[] }[];
}

/** What the host answers to `overview`. */
export type Answer =
  /** The node told this operator what it sees. */
  | { readonly state: "in"; readonly operator: string; readonly overview: Overview }
  /** The node does not take this browser for an operator's, and says why. */
  | { readonly state: "out"; readonly why: string }
  /** The node did not answer, or failed. */
  | { readonly state: "away"; readonly why: string };

/** What a node served of a space each minute of the last day, the oldest first: `oleaph_console::history`. */
export interface Track {
  /** When each minute began, in milliseconds since the Unix epoch. A minute the node was away is missing. */
  readonly at: readonly number[];
  /** Requests a second. */
  readonly reads: readonly number[];
  readonly writes: readonly number[];
  /** What was stored. */
  readonly bytes: readonly number[];
}
