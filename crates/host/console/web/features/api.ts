// What the page's host answers the app, and what a node tells its console: the shapes of
// `oleaph_node::shown::overview`. An id is a decimal string, as a number does not hold them all.

export interface Overview {
  /** When the node looked, in milliseconds since the Unix epoch. */
  readonly asOf: number;
  readonly node: Me;
  /** The shards the node holds a replica of. */
  readonly shards: readonly Shard[];
  /** What the node's replica of the meta shard knows: nothing if it holds none. */
  readonly cluster: Cluster | null;
}

export interface Me {
  readonly id: string;
  readonly version: string;
  readonly started: number;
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
}

export interface Cluster {
  readonly spaces: readonly { readonly id: string; readonly name: string; readonly assurance: "cft" | "bft" }[];
  readonly shards: readonly { readonly id: string; readonly space: string; readonly nodes: readonly string[] }[];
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
