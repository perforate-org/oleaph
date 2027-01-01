/** What answers the calls of a client over HTTP. */

import { Reader, Writer } from "@oleaph/data/wire";
import { isPrincipal } from "@oleaph/signer/wire";

import type * as binding from "../binding.ts";
import { OleaphError } from "../error.ts";
import { type Act, type Door, opened, timed } from "./door.ts";
import { Live, Rows } from "./flow.ts";

/** The names of spaces, as `SpaceName` has them. */
const NAME = /^[a-z]([a-z0-9-]{0,61}[a-z0-9])?$/;

/** Someone who did not sign in, as a node is told. */
const NOBODY = "nobody";

export class Cluster implements binding.Cluster {
  readonly #door: Door;
  readonly #usual: string;

  /** The one behind `door`, whose URL names the space `usual`. */
  constructor(door: Door, usual: string) {
    this.#door = door;
    this.#usual = usual;
  }

  async space(name = this.#usual): Promise<Space> {
    this.#door.check();
    return this.at(name);
  }

  /** The space `name`, which nothing says is there. */
  at(name: string): Space {
    return new Space(this.#door, name);
  }

  stoppable(id: number): void {
    this.#door.stoppable(id);
  }

  stop(id: number): void {
    this.#door.stop(id);
  }

  close(): void {
    this.#door.close();
  }
}

export class Space implements binding.Space {
  readonly #door: Door;
  readonly name: string;

  constructor(door: Door, name: string) {
    if (!NAME.test(name)) {
      throw new OleaphError("invalid-argument", `\`${name}\` is no name of a space`);
    }
    this.#door = door;
    this.name = name;
  }

  #call(id: number, act: Act, body: Uint8Array): void {
    this.#door.call(id, { space: this.name, act, body });
  }

  get(id: number, key: Uint8Array): void {
    this.#call(id, "get", key);
  }

  getExpiring(id: number, key: Uint8Array): void {
    this.#call(id, "expiring", key);
  }

  getMany(id: number, keys: Uint8Array): void {
    this.#call(id, "values", keys);
  }

  /** None: nothing would tell the program that a copy is old. */
  copies(): null {
    return null;
  }

  cached(id: number, keys: Uint8Array): void {
    this.getMany(id, keys);
  }

  range(id: number, asked: Uint8Array): void {
    this.#call(id, "range", asked);
  }

  page(id: number, asked: Uint8Array): void {
    this.#call(id, "page", asked);
  }

  write(id: number, writes: Uint8Array): void {
    this.#call(id, "write", writes);
  }

  graph(): Graph {
    return new Graph(this.#door, this.name);
  }

  live(): Live {
    return new Live(this.#door, this.name);
  }

  transact(): binding.Transaction {
    return this.#door.transact(this.name);
  }

  async look(key: Uint8Array): Promise<binding.Look> {
    const looked = opened(await this.#door.once({ space: this.name, act: "look", body: key }));
    const read = new Reader(looked ?? new Uint8Array());
    const token = read.bytes();
    const held = read.byte() === 0 ? null : read.rest();
    return {
      held: () => held,
      write: (id, writes) => {
        this.#call(id, "rewrite", new Writer().bytes(token).raw(writes).frame);
      },
    };
  }
}

export class Graph implements binding.Graph {
  readonly #door: Door;
  /** The name of the space whose graph it is. */
  readonly space: string;
  /** Whom it is asked for, as a node is told, if not for the program. */
  readonly user: string | undefined;

  constructor(door: Door, space: string, user?: string) {
    this.#door = door;
    this.space = space;
    this.user = user;
  }

  forUser(user: string | null): Graph {
    if (user !== null && !isPrincipal(user)) {
      throw new OleaphError("invalid-argument", `\`${user}\` is no principal`);
    }
    return new Graph(this.#door, this.space, user ?? NOBODY);
  }

  live(): Live {
    return new Live(this.#door, this.space);
  }

  query(id: number, asked: Uint8Array): void {
    this.#door.call(id, { ...this.#whose, act: "query", body: asked });
  }

  stream(asked: Uint8Array): Rows {
    return new Rows(this.#door, { ...this.#whose, act: "rows", body: asked.slice() });
  }

  snapshot(): Snapshot {
    this.#door.check();
    return new Snapshot(this.#door, this.#whose);
  }

  get #whose() {
    return { space: this.space, user: this.user };
  }
}

/** A graph as of the moment that its first query is answered at. */
class Snapshot implements binding.Snapshot {
  readonly #door: Door;
  readonly #whose: { readonly space: string; readonly user: string | undefined };
  /** Told once a query was answered. */
  #moment: Promise<bigint> | undefined;

  constructor(door: Door, whose: { readonly space: string; readonly user: string | undefined }) {
    this.#door = door;
    this.#whose = whose;
  }

  query(id: number, asked: Uint8Array): void {
    const kept = asked.slice();
    this.#door.settle(id, async (signal) => {
      const moment = await this.#moment?.catch(() => undefined);
      const answer = this.#then(moment ?? 0n, kept, signal);
      if (moment === undefined) {
        this.#moment = answer.then(({ moment }) => moment);
        this.#moment.catch(() => {});
      }
      return (await answer).frame;
    });
  }

  /** What `asked` finds as of `moment`, or of now if that is 0: a frame, and as of when. */
  async #then(moment: bigint, asked: Uint8Array, signal: AbortSignal | undefined) {
    const body = new Writer().signed(moment).raw(asked).frame;
    const came = await timed(this.#door.once({ ...this.#whose, act: "then", body }, signal));
    const read = new Reader(opened(came) ?? new Uint8Array(8));
    const of = read.long();
    return { moment: of, frame: new Writer().unsigned(0).byte(1).bytes(read.rest()).frame };
  }
}
