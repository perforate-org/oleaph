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

/** What the apps of a space logged last: `oleaph_node`'s `client::watch::paged`. */
export interface Logs {
  /** The apps that have logs, whether or not they were asked for. */
  readonly apps: readonly string[];
  /** The last one first. */
  readonly calls: readonly Call[];
  /** What each node lacks, or why it told nothing. */
  readonly missing: readonly string[];
}

export type Level = "debug" | "info" | "warn" | "error";

/** What a statement did until it was answered. */
export interface Effort {
  /** How long it ran in vain, in microseconds. */
  readonly waited: number;
  /** How many rows it read. */
  readonly read: number;
  /** The names of the indexes that it looked into. */
  readonly indexes: readonly string[];
}

/** A call of an app that printed something, failed or took long, or what happened to a node. */
export interface Call {
  /** When it began, in milliseconds since the Unix epoch. */
  readonly at: number;
  readonly app: string;
  readonly trigger: "http" | "procedure" | "answer" | "message" | "sql" | "gql" | "redis" | "login" | "setting" | "node";
  /** The path or the procedure that was asked for, the statement without its values, or what happened to the node. */
  readonly asked: string;
  /** What it answered an HTTP request with. */
  readonly status: number | null;
  /** How many rows a statement was answered with. */
  readonly rows: number | null;
  /** Why it failed, if it did. */
  readonly failed: string | null;
  /** How much what it came to matters. */
  readonly level: Level;
  /** The number of the request it belongs to. */
  readonly request: string;
  /** Where which version of the app ran, if one did. */
  readonly shard: string | null;
  readonly version: string | null;
  /** How many alike it stands for. */
  readonly times: number;
  /** How long it took, in microseconds. */
  readonly took: number;
  /** What a slow statement did, if that was told. */
  readonly effort: Effort | null;
  /** The nodes that ran it. */
  readonly nodes: readonly string[];
  /** How many lines it printed, those that were not kept too. */
  readonly printed: number;
  readonly lines: readonly Printed[];
}

export interface Printed {
  /** Which of the lines of its call it is, from 0 on. */
  readonly number: number;
  readonly level: Level;
  readonly text: string;
}

/** An app of a space, as the node's replica of the meta shard knows it: `oleaph_node::shown::apps`. */
export interface App {
  /** The version that runs: none while no publisher put one yet. */
  readonly live: string | null;
  /** What that says it was built with: nothing if it does not. */
  readonly built: Built | null;
  /** Those that ran before it and are kept, the newest first. */
  readonly before: readonly string[];
  /** Those that are kept to be tried. */
  readonly tried: readonly string[];
  /** How far the version is that some people get before everybody does: nothing if none is on its way. */
  readonly rollout: Rollout | null;
  readonly publishers: readonly Publisher[];
  /** The changes of its versions, the newest first. */
  readonly history: readonly Change[];
}

/** What a version of an app says it was built with, and what is known against it. */
export interface Built {
  /** The version of Go, such as `go1.27.5`: missing of an app in another language. */
  readonly go?: string;
  /** The version of Oleaph's SDK. */
  readonly sdk?: string;
  readonly commit?: string;
  /** The vulnerabilities of that Go: nothing while nobody told the node. */
  readonly flaws: readonly Flaw[] | null;
  /** The next version of the same line of Go without them. */
  readonly fix: string | null;
}

/** A vulnerability of a version of Go. */
export interface Flaw {
  /** Its name, such as `GO-2026-1234`. */
  readonly id: string;
  readonly summary: string;
  readonly fixed: string | null;
}

/** The apps of a space, by name. */
export type Apps = { readonly [name: string]: App };

/** Who vouches for a job: the service that keeps its repository, or a machine with a key of its own. */
export interface Home {
  readonly service: "github" | "gitlab" | "key";
  /** The service's URL, or the principal of the machine's key. */
  readonly issuer: string;
  /** The repository's number, which stays when it is renamed. Nothing for a machine. */
  readonly repository: string | null;
}

/** The CI jobs, or the machine, that may put versions of an app. */
export interface Publisher extends Home {
  readonly id: string;
  /** Nothing for a machine. */
  readonly workflow: string | null;
  /** What becomes of their versions: those of a pull request run as an app of their own. */
  readonly may: "live" | "candidate" | "pull";
  /** Whose code they run: nothing if it is that of any pull request, or if a machine decides. */
  readonly code: Code | null;
  readonly bucket: string | null;
}

/** Whose code a job runs. */
export interface Code {
  readonly kind: "branch" | "tag" | "environment" | "pull" | "merged";
  /** Nothing if it is any tag, or a pull request whose number the service did not say. */
  readonly name: string | null;
}

export interface Change {
  /** When, in milliseconds since the Unix epoch. */
  readonly at: number;
  /**
   * What was done with the version: from a percentage on, so many of the people get it. Or what
   * nobody may ask the app for until a moment, or may ask again, while the version was live.
   */
  readonly change: "live" | "tried" | "switched" | "shadow" | `${number}%` | "stopped" | "held" | "resumed" | Pausing;
  readonly version: string;
  readonly by: Author;
}

/** What nobody may ask an app for, such as `paused:POST+/login@1767052800000`. */
export type Pausing = `paused:${string}@${number}` | `unpaused:${string}` | `pauses:${string}`;

/** Who made a change. */
export type Author =
  | { readonly kind: "operator" }
  | { readonly kind: "controller"; readonly principal: string }
  /** Nobody: a version on its way moved by itself. */
  | { readonly kind: "rollout"; readonly failed: Failed }
  /** Nobody: the members of a BFT shard found this of a version on its way. */
  | { readonly kind: "committee"; readonly found: "onward" | "failing" | "elsewhere" }
  | Job;

/** A version of an app on its way to everybody: `oleaph_node::shown::steering`. */
export interface Rollout {
  /** Its number, which no other of the app has. */
  readonly turn: number;
  readonly version: string;
  /** The steps that it takes, before everybody gets it. */
  readonly steps: readonly Step[];
  /** Which of them it is at, from 0. */
  readonly at: number;
  /** When that one is over, in milliseconds since the Unix epoch: never, while it is held. */
  readonly over: number | null;
  readonly failed: Failed;
  /** How those fare who get the version before. */
  readonly others: "asBefore" | "worse";
}

export interface Step {
  /** How many of the people get the version, in hundredths of a percent: nobody while it is tried in the shadow. */
  readonly share: number;
  /** For how many seconds. */
  readonly lasts: number;
}

/** How many people were failed. */
export interface Failed {
  readonly new: number;
  readonly old: number;
  /** By the new version alone, in the shadow. */
  readonly shadow: number;
}

/** What is to become of a version on its way. */
export interface Steer {
  readonly space: string;
  readonly app: string;
  readonly turn: number;
  readonly word: Word;
}

/** `next` names the step that the version was seen at. */
export type Word = { readonly next: number } | "hold" | "resume" | "abort";

/** What the host answers to `steer`. */
export type Steering = { readonly state: "steered" } | Refused;

/** A CI job of a publisher, or what its machine says of one. */
export interface Job extends Home {
  readonly kind: "publisher";
  readonly id: string;
  /** The repository's name when it ran. */
  readonly name: string;
  readonly code: Code;
  readonly commit: string;
  /** Nothing for a machine. */
  readonly run: string | null;
}

/** What names a repository, and the app that its jobs are to put versions of: `oleaph_node::shown::linking`. */
export interface Wish {
  readonly space: string;
  readonly app: string;
  /** Where the jobs ask for it. */
  readonly node: string;
  readonly repository: string;
  readonly branch?: string;
  readonly publishing: "live" | "candidate";
  readonly bucket?: string;
  readonly build?: string;
  /** What the repository's service is asked with. The node keeps it nowhere. */
  readonly token?: string;
}

/** What is left to commit to a linked repository. */
export interface Linked {
  readonly files: readonly {
    readonly path: string;
    readonly text: string;
    /** Whether the text is all of a new file, or goes to the end of one. */
    readonly place: "new" | "added";
  }[];
}

/** Why the node did not do what an operator wanted. */
export interface Refused {
  readonly state: "refused";
  readonly why: string;
}

/** What the host answers to `link`. */
export type Linking =
  | { readonly state: "linked"; readonly linked: Linked }
  | Refused;

/** A repository at GitHub that the node's app was given to read. */
export interface Picked {
  readonly url: string;
  readonly visibility: "public" | "private" | "internal";
}

/** The node's GitHub App and what it reads: `oleaph_node::shown::github`. */
export interface GitHub {
  /** Nothing while the node has none. */
  readonly app: {
    readonly name: string;
    /** The page to pick its repositories at. */
    readonly picking: string;
  } | null;
  readonly repositories: readonly Picked[];
}

/** What the host answers when it is asked for the node's GitHub App. */
export type Sources =
  | ({ readonly state: "told" } & GitHub)
  /** The node did not take the one that GitHub just made. */
  | { readonly state: "refused"; readonly why: string }
  /** The node may have one, but did not say what it reads. */
  | { readonly state: "failed"; readonly why: string };

/** A row of an answer: a value for each column. */
export type Row = readonly unknown[];

/** What an operator asks the graph of a space: `oleaph_node::shown::graph`. */
export interface Question {
  readonly space: string;
  readonly language: "gql" | "sql";
  readonly query: string;
  /** By their names without the `$`. */
  readonly parameters?: { readonly [name: string]: unknown };
}

export interface Found {
  readonly columns: readonly string[];
  readonly rows: readonly Row[];
  /** Whether there are others than the node told. */
  readonly rest: "none" | "some";
}

/** What the host answers to `query`. */
export type Finding = ({ readonly state: "found" } & Found) | Refused;

/** The labels of a space that this operator was granted to see. */
export interface Labels {
  /** Whether they may see anything of it, though there may be nothing. */
  readonly sees: "nothing" | "something";
  readonly nodes: readonly string[];
  readonly edges: readonly string[];
}
