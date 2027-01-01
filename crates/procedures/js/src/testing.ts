/// <reference path="./host.d.ts" />

/**
 * A database in memory, for the tests of an app: they run on Node, with no
 * node of Oleaph.
 *
 * ```ts
 * // likes.test.ts, run by `node --import @oleaph/app/testing --test`
 * import assert from "node:assert/strict";
 * import { beforeEach, test } from "node:test";
 * import { testDb } from "@oleaph/app/testing";
 * import { likes } from "../src/likes.ts";
 *
 * beforeEach(() => testDb.clear());
 *
 * test("one likes a post once", () => {
 *   assert.equal(likes.of("post").add("ann"), true);
 *   assert.equal(likes.of("post").add("ann"), false);
 * });
 * ```
 *
 * It holds keys and values, so maps, sets, cells, journals, queues, limits,
 * volumes, caches and what is made of them work. Each write applies at once, also where a call then fails. The graph,
 * search, files and what an app sends are not there, and throw.
 */

import type * as clockHost from "oleaph:db/clock@0.1.0";
import type * as formatsHost from "oleaph:db/formats@0.1.0";
import type * as keysHost from "oleaph:db/keys@0.1.0";
import type * as resultsHost from "oleaph:db/results@0.1.0";
import { createRequire, registerHooks } from "node:module";
import { t } from "@oleaph/data";
import { Reader, Writer } from "@oleaph/data/wire";
import { forgetAsked } from "./formats.ts";
import { forget } from "./pages.ts";
import type * as procedures from "./procedures.ts";

/** Loads what itself imports the host, once an app asks for it. */
const require = createRequire(import.meta.url);

/** What a key holds, and the moment that ends, if it does. */
interface Held {
  readonly value: Uint8Array;
  readonly ends: bigint | undefined;
}

type Entry = [Uint8Array, Uint8Array];

/** Keys and what they hold, as `now` finds them. */
class Keys {
  readonly #held = new Map<string, Held>();
  readonly #now: () => bigint;
  /** Throws where a result is worked out, which only reads. */
  readonly #writes: () => void;

  constructor(now: () => bigint, writes: () => void) {
    this.#now = now;
    this.#writes = writes;
  }

  clear(): void {
    this.#held.clear();
  }

  /** The functions that an app imports. */
  readonly host: typeof keysHost = {
    get: (key) => this.#at(key)?.value.slice(),
    put: (key, value) => this.#put(key, value, undefined),
    putExpiring: (key, value, expiresIn) => this.#put(key, value, this.#now() + expiresIn),
    take: (key) => {
      this.#writes();
      const held = this.#at(key);
      this.#held.delete(named(key));
      return held?.value;
    },
    add: (key, by) => {
      const held = this.#at(key);
      const sum = (held === undefined ? 0n : integer(held.value)) + BigInt.asIntN(64, by);
      if (sum !== BigInt.asIntN(64, sum)) {
        throw refusal("overflow");
      }
      this.#put(key, t.i64.value.toBytes(sum), held?.ends);
      return sum;
    },
    entries: (start, end, limit) => this.#within(start, end).slice(0, limit),
    entriesBack: (start, end, limit) => this.#within(start, end).reverse().slice(0, limit),
    entriesPacked: (start, end, limit, order) => {
      const entries = this.#within(start, end);
      const packed = new Writer();
      for (const [key, value] of (order === "ascending" ? entries : entries.reverse()).slice(0, limit)) {
        packed.bytes(key).bytes(value);
      }
      return packed.frame.slice();
    },
    getPacked: (keys) => {
      const [asked, packed] = [new Reader(keys), new Writer()];
      while (asked.more) {
        const held = this.#at(asked.bytes());
        packed.byte(held === undefined ? 0 : 1);
        if (held !== undefined) packed.bytes(held.value);
      }
      return packed.frame.slice();
    },
    putPacked: (entries, expiresIn) => {
      const packed = new Reader(entries);
      const ends = expiresIn === undefined ? undefined : this.#now() + expiresIn;
      while (packed.more) {
        this.#put(packed.bytes(), packed.bytes(), ends);
      }
    },
    removeEntries: (start, end, limit) => {
      this.#writes();
      const removed = this.#within(start, end).slice(0, limit);
      for (const [key] of removed) {
        this.#held.delete(named(key));
      }
      return removed.length;
    },
  };

  #at(key: Uint8Array): Held | undefined {
    const held = this.#held.get(named(key));
    return held === undefined || this.#over(held) ? undefined : held;
  }

  #over({ ends }: Held): boolean {
    return ends !== undefined && ends <= this.#now();
  }

  #put(key: Uint8Array, value: Uint8Array, ends: bigint | undefined): Uint8Array | undefined {
    this.#writes();
    const old = this.#at(key);
    this.#held.set(named(key), { value: value.slice(), ends });
    return old?.value;
  }

  /** The entries from `start` to before `end`, in key order. */
  #within(start: Uint8Array, end: Uint8Array | undefined): Entry[] {
    const [first, last] = [named(start), end === undefined ? undefined : named(end)];
    return [...this.#held]
      .filter(([key, held]) => key >= first && (last === undefined || key < last) && !this.#over(held))
      .sort(([one], [other]) => (one < other ? -1 : 1))
      .map(([key, { value }]) => [new Uint8Array(Buffer.from(key, "hex")), value.slice()]);
  }
}

/** `key` in hex, which sorts as its bytes do. */
const named = (key: Uint8Array): string => Buffer.from(key).toString("hex");

/** What the host throws where it refuses. */
const refusal = (why: string): Error => Object.assign(new Error(why), { payload: why });

/** The integer `value` holds. */
function integer(value: Uint8Array): bigint {
  try {
    return t.i64.value.fromBytes(value);
  } catch {
    throw refusal("not-an-integer");
  }
}

/** The database that an app under test reads and writes. */
class TestDb {
  #now = 0n;
  /** The format that the app is to write, if not the newest. */
  #writing: number | undefined;
  /** The caches whose results are worked out, one within another. */
  readonly #working: string[] = [];
  readonly #own = new Keys(() => this.#now, () => this.#writes());
  readonly #shared = new Keys(() => this.#now, () => this.#writes());

  /** Forgets all it holds, and sets its clock back to 0. */
  clear(): void {
    this.#own.clear();
    this.#shared.clear();
    forget();
    this.writing = undefined;
    this.#now = 0n;
  }

  /** @internal Has the app write the format `format`, as while an older version of it runs: the newest for none. */
  set writing(format: number | undefined) {
    this.#writing = format;
    forgetAsked();
  }

  /** Has `length` milliseconds pass: `db.now()` says so, and values expire. */
  advance(length: number): void {
    this.#now += BigInt(length);
  }

  /** @internal The functions of the host, by interface. */
  get host(): Record<string, object> {
    const clock: typeof clockHost = {
      now: () => {
        const cache = this.#working.at(-1);
        if (cache !== undefined) {
          throw new Error(`the cache ${cache} cannot depend on the time, unless it is an argument`);
        }
        return this.#now;
      },
    };
    const results: typeof resultsHost = { get: (name, argument) => this.#result(name, argument) };
    const formats: typeof formatsHost = { writing: () => this.#writing };
    return { keys: this.#own.host, shared: this.#shared.host, clock, formats, results };
  }

  #writes(): void {
    if (this.#working.length > 0) throw refusal("read-only");
  }

  /**
   * The result `name`, worked out each time, and twice: where the two differ,
   * something else than its argument and the data is part of it.
   */
  #result(name: string, argument: Uint8Array): Uint8Array {
    const { answered } = require("./procedures.ts") as typeof procedures;
    const work = () => answered("oleaph:result", [new TextEncoder().encode(name), argument]) as Uint8Array;
    this.#working.push(name);
    try {
      const [result, again] = [work(), work()];
      if (Buffer.compare(result, again) !== 0) {
        throw new Error(`the cache ${name} came to another result when asked again`);
      }
      return result;
    } finally {
      this.#working.pop();
    }
  }
}

/** The database that every test of a file shares: clear it before each. */
export const testDb: TestDb = new TestDb();

/** What an app may import that a test has none of. */
const ABSENT: Record<string, readonly string[]> = {
  cached: ["query"],
  caller: ["get"],
  channels: ["publish"],
  gql: ["query"],
  objects: ["create", "head", "read", "put", "list", "vouch", "revoke", "open", "close"],
  outcalls: ["send", "sendMessage", "schedule"],
  search: ["find"],
  words: ["give", "withdraw"],
};

const absent = (name: string): object =>
  Object.fromEntries(
    (ABSENT[name] ?? []).map((asked) => [
      asked,
      () => {
        throw new Error(`the database of a test has no ${name}: run the app on a node to test what uses it`);
      },
    ]),
  );

const HOST = /^oleaph:db\/([a-z]+)@/;
const HELD = "oleaph.testing";

Object.assign(globalThis, { [Symbol.for(HELD)]: (name: string) => testDb.host[name] ?? absent(name) });

registerHooks({
  resolve: (specifier, context, next) =>
    HOST.test(specifier) ? { url: specifier, shortCircuit: true } : next(specifier, context),
  load(url, context, next) {
    const name = HOST.exec(url)?.[1];
    if (name === undefined) {
      return next(url, context);
    }
    const names = Object.keys(testDb.host[name] ?? absent(name));
    const source = `export const { ${names.join(", ")} } = globalThis[Symbol.for("${HELD}")]("${name}");`;
    return { format: "module", source, shortCircuit: true };
  },
});
