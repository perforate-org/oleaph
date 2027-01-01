/**
 * What answers the calls of a client: the native half (`native/binding.cjs`), or
 * a node over HTTP (`http/`).
 *
 * Each call has a number, by which its answer comes to `Calls.take`. Keys, what
 * is asked and what is answered are bytes. `oleaph_driver` says what each does.
 */

/** A cluster joined. */
export interface Cluster {
  /** The space named `name`, or else the one the URL names. */
  space(name?: string): Promise<Space>;
  /** Lets the call `id`, which is made next, be stopped. */
  stoppable(id: number): void;
  /** Stops the call `id`, if it only reads. Nobody waits for it any more. */
  stop(id: number): void;
  close(): void;
}

/** A space of it, whose keys and values are bytes. */
export interface Space {
  readonly name: string;
  get(id: number, key: Uint8Array): void;
  getExpiring(id: number, key: Uint8Array): void;
  getMany(id: number, keys: Uint8Array): void;
  /** What {@link Space.cached} answers, if a copy that is good is kept of each. */
  copies(keys: Uint8Array): Uint8Array | null;
  cached(id: number, keys: Uint8Array): void;
  range(id: number, asked: Uint8Array): void;
  page(id: number, asked: Uint8Array): void;
  write(id: number, writes: Uint8Array): void;
  graph(): Graph;
  live(): Live;
  transact(): Transaction;
  look(key: Uint8Array): Promise<Look>;
}

/** What a key held as it was looked at. */
export interface Look {
  held(): Uint8Array | null;
  /** Applies `writes` if the key was not written since. */
  write(id: number, writes: Uint8Array): void;
}

/** The graph of a space. */
export interface Graph {
  forUser(user: string | null): Graph;
  live(): Live;
  query(id: number, asked: Uint8Array): void;
  stream(asked: Uint8Array): Rows;
  snapshot(): Snapshot;
}

/** The graph of a space as of one moment. */
export interface Snapshot {
  query(id: number, asked: Uint8Array): void;
}

/** The rows of an answer: the next page as a frame, or nothing after the last. */
export interface Rows {
  next(id: number): void;
  close(): void;
}

/** Some questions, and their answers whenever they are others than before. */
export interface Live {
  getMany(space: Space, keys: Uint8Array): void;
  range(space: Space, asked: Uint8Array): void;
  query(graph: Graph, asked: Uint8Array): void;
  next(id: number): void;
  close(): void;
}

/** A transaction under way: each call writes `writes` first. */
export interface Transaction {
  getMany(id: number, writes: Uint8Array, keys: Uint8Array): void;
  range(id: number, writes: Uint8Array, asked: Uint8Array): void;
  query(id: number, writes: Uint8Array, asked: Uint8Array): void;
  commit(id: number, writes: Uint8Array): void;
  verify(id: number): void;
  /** Lets go of what it holds, where that is not done once nobody refers to it. */
  close?(): void;
}
