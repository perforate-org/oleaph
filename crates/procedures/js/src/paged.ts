/**
 * Pages of bytes, each under a key of its own: `area/pages.rs` of the Rust SDK
 * says how they are kept.
 */

import { type KeyType, t, TypedMap } from "@oleaph/data";
import type { Standard } from "@oleaph/data/wire";
import * as db from "./db.ts";
import { forget, known, remember, trimmed } from "./pages.ts";
import type { Scope } from "./scope.ts";

/** What is kept beside pages is remembered as if it were a page before them. */
const EXTENT = -1;

/** Which layout the pages, and what is kept beside them, are in: the first byte of the latter. */
const LAYOUT = 1;

const NOTHING = new Uint8Array();

/** A page, and what it holds up to the zeros it ends in. */
export type Held = [page: number, held: Uint8Array];

/** The pages under a prefix. What it gives is not to be written to. */
export class Pages {
  readonly #pages: TypedMap<number, Uint8Array>;
  readonly #extent: TypedMap<true, Uint8Array>;
  readonly #name: string;

  constructor(scope: Scope, standard: (typeof Standard)[keyof typeof Standard]) {
    const { prefix } = scope.holding(standard, t.empty, t.empty);
    // Without a name, so that a page is its bytes: no change is made of them.
    const under = <K>(key: KeyType<K>) => new TypedMap(prefix, key.key, t.bytes.value, NOTHING);
    this.#pages = under(t.u32);
    this.#extent = under(t.empty);
    this.#name = String.fromCharCode(...this.#pages.prefix);
  }

  /** The bytes that each of their keys begins with. */
  get prefix(): Uint8Array {
    return this.#pages.prefix;
  }

  /** What is kept beside the pages, under the bare prefix, up to the zeros it ends in. */
  get extent(): Uint8Array {
    let held = known(this.#name, EXTENT);
    if (held === undefined) {
      held = db.get(this.#extent, true) ?? NOTHING;
      remember(this.#name, EXTENT, held);
    }
    if (held.length > 0 && held[0] !== LAYOUT) {
      throw new Error(`it is kept in layout ${held[0]}, which this version of the SDK does not know`);
    }
    return held.subarray(1);
  }

  set extent(bytes: Uint8Array) {
    const some = trimmed(bytes);
    let held = NOTHING;
    if (some.length === 0) {
      db.delete(this.#extent, true);
    } else {
      held = new Uint8Array(some.length + 1);
      held[0] = LAYOUT;
      held.set(some, 1);
      db.put(this.#extent, true, held);
    }
    remember(this.#name, EXTENT, held);
  }

  /** What `page` holds. */
  get(page: number): Uint8Array {
    let held = known(this.#name, page);
    if (held === undefined) {
      held = db.get(this.#pages, page) ?? NOTHING;
      remember(this.#name, page, held);
    }
    return held;
  }

  /** Reads those of `pages` that are not known, all at once. */
  fetch(pages: number[]): void {
    const asked = pages.filter((page) => known(this.#name, page) === undefined);
    if (asked.length > 0) {
      const held = db.getMany(this.#pages, asked);
      asked.forEach((page, at) => remember(this.#name, page, held[at] ?? NOTHING));
    }
  }

  /** Has each page hold what is beside it, which is not to be written to again. */
  put(pages: readonly Held[], options?: db.PutOptions): void {
    const held = pages.map(([page, bytes]): Held => [page, trimmed(bytes)]);
    const kept = held.filter(([, bytes]) => bytes.length > 0);
    if (kept.length > 0) {
      db.putMany(this.#pages, kept, options);
    }
    for (const [page, bytes] of held) {
      if (bytes.length === 0) {
        db.delete(this.#pages, page);
      }
      remember(this.#name, page, bytes);
    }
  }

  /** The first page from `start` to before `end` that holds anything. */
  first(start: number, end: number): number | undefined {
    return db.range(this.#pages, { gte: start, lt: end, limit: 1 })[0]?.[0];
  }

  /** Drops the pages from `start` to before `end`. */
  drop(start: number, end: number): void {
    db.deleteRange(this.#pages, { gte: start, lt: end });
    forget();
  }
}
