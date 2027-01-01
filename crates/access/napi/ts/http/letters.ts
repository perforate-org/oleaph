/**
 * Calls that this client checks itself: the Rust client, as WebAssembly, whose
 * letters to the members of committees any node passes on. The other side of
 * `client/web/src/lib.rs`, and of `remote/src/post.rs`.
 */

import { load } from "#wasm";
import { Writer } from "@oleaph/data/wire";

import { type Begun, Client, type Flowing } from "../../web/oleaph_web_client.js";
import type * as binding from "../binding.ts";
import type { Calls } from "../calls.ts";
import { OleaphError } from "../error.ts";
import { type Asked, Door, type Frames, opened, timed } from "./door.ts";
import { KIND, Parts, stranger } from "./posted.ts";
import { COMMIT, QUERY, RANGE, VALUES, VERIFY } from "./talk.ts";

/** What the client knows by a code: that it and the node cannot talk. */
const KNOWN: Readonly<Record<number, string>> = { 401: "stranger", 409: "release" };

const NOTHING = new Uint8Array();

/** The client's WebAssembly, of which there is to be one alone. */
let loaded: Promise<void> | undefined;

/** What comes back for the letters `bag`, which are posted to `to` once asked for. */
class Delivery implements AsyncIterator<Uint8Array> {
  readonly #to: URL;
  readonly #bag: Uint8Array;
  readonly #stop = new AbortController();
  #parts: Promise<Parts> | undefined;

  constructor(to: URL, bag: Uint8Array) {
    this.#to = to;
    this.#bag = bag;
  }

  async #post(): Promise<Parts> {
    const response = await fetch(this.#to, {
      method: "POST",
      headers: { "content-type": KIND },
      body: this.#bag as Uint8Array<ArrayBuffer>,
      redirect: "manual",
      signal: this.#stop.signal,
    });
    if (response.status === 200 && response.body !== null) {
      return new Parts(response.body, this.#stop);
    }
    const code = response.headers.get("content-type") === KIND ? KNOWN[response.status] : undefined;
    throw Object.assign(new Error(await stranger(response)), { code });
  }

  async next(): Promise<IteratorResult<Uint8Array>> {
    const parts = await (this.#parts ??= this.#post());
    const value = await parts.more();
    return value === undefined ? { done: true, value } : { done: false, value };
  }

  async return(): Promise<IteratorResult<Uint8Array>> {
    this.#stop.abort();
    return { done: true, value: undefined };
  }
}

/** What `work` comes to. The Rust client throws the frame of a failure. */
async function heard<T>(work: Promise<T> | (() => T)): Promise<T> {
  try {
    return await (typeof work === "function" ? work() : work);
  } catch (error) {
    if (error instanceof Uint8Array) {
      opened(error);
    }
    throw error;
  }
}

/** Resolves once `signal` aborts. */
function stopped(signal: AbortSignal | undefined): Promise<void> {
  return new Promise((stop) => {
    if (signal?.aborted) stop();
    signal?.addEventListener("abort", () => stop(), { once: true });
  });
}

/** The committees that charters lead to, behind any node. */
export class Letters extends Door {
  readonly #post: (bag: Uint8Array) => Delivery;
  readonly #key: string;
  readonly #charters: string[];
  #client: Client | undefined;

  private constructor(base: URL, key: string, charters: readonly string[], calls: Calls) {
    super(calls);
    const to = new URL("/_db/_/letters", base);
    this.#post = (bag) => new Delivery(to, bag);
    this.#key = key;
    this.#charters = [...charters];
  }

  /** Those of `charters`, as the client that holds `key`, behind the node at `base`. */
  static async behind(
    base: URL,
    key: string,
    charters: readonly string[],
    calls: Calls,
  ): Promise<Letters> {
    await (loaded ??= load());
    return new Letters(base, key, charters, calls);
  }

  async #joined(): Promise<Client> {
    this.check();
    // Two calls at once may each join: what a request at the edge began, another
    // must not wait for.
    const { connect } = Client;
    const joining = async () => heard(connect(this.#post, this.#key, this.#charters));
    return this.#client ?? (this.#client = await joining());
  }

  async #reach({ space, user }: Pick<Asked, "space" | "user">) {
    const client = await this.#joined();
    return heard(client.reach(space, user));
  }

  async once(asked: Asked, signal?: AbortSignal): Promise<Uint8Array> {
    const reached = await this.#reach(asked);
    return reached.ask(asked.act, asked.body, stopped(signal));
  }

  async frames(asked: Asked, stop: AbortController): Promise<Frames> {
    const stops = stopped(stop.signal);
    let flow: Flowing;
    if (asked.act === "live") {
      const client = await this.#joined();
      flow = await heard(client.live(asked.body));
    } else {
      flow = (await this.#reach(asked)).rows(asked.body);
    }
    void stops.then(() => flow.close());
    return { next: () => flow.next(stops) };
  }

  transact(space: string): binding.Transaction {
    const begun = this.#reach({ space }).then((reached) => heard(() => reached.transact()));
    return new Transaction(this, begun);
  }
}

/** A transaction, which the Rust client runs here. */
class Transaction implements binding.Transaction {
  readonly #door: Door;
  readonly #begun: Promise<Begun>;

  constructor(door: Door, begun: Promise<Begun>) {
    this.#door = door;
    this.#begun = begun;
    // Each call says why it failed.
    begun.catch(() => {});
  }

  #ask(id: number, act: number, writes: Uint8Array, rest: Uint8Array): void {
    const message = new Writer().unsigned(id).byte(act).bytes(writes).raw(rest).frame;
    this.#door.settle(id, () => {
      const answer = this.#begun.then((begun) => begun.ask(message));
      return act === QUERY ? timed(answer) : answer;
    });
  }

  getMany(id: number, writes: Uint8Array, keys: Uint8Array): void {
    this.#ask(id, VALUES, writes, keys);
  }

  range(id: number, writes: Uint8Array, asked: Uint8Array): void {
    this.#ask(id, RANGE, writes, asked);
  }

  query(id: number, writes: Uint8Array, asked: Uint8Array): void {
    this.#ask(id, QUERY, writes, asked);
  }

  commit(id: number, writes: Uint8Array): void {
    this.#ask(id, COMMIT, writes, NOTHING);
  }

  verify(id: number): void {
    this.#ask(id, VERIFY, NOTHING, NOTHING);
  }

  close(): void {
    // What it wrote is dropped with it, once the calls under way are done.
    this.#begun.then((begun) => begun.free(), () => {});
  }
}
