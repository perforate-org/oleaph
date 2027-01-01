/**
 * Pages of bytes, each under a key of its own: `area/pages.rs` of the Rust SDK
 * says how they are kept.
 */

import * as keysHost from "oleaph:db/keys@0.1.0";
import { type KeyType, mark, type Span, split, t, TypedMap } from "@oleaph/data";
import { isMarked, markOf, TOGETHER } from "@oleaph/data/wire";
import { hosted } from "./build.ts";
import * as db from "./db.ts";
import { FIRST } from "./formats.ts";
import { milliseconds } from "./lives.ts";
import { asking } from "./refused.ts";
import { copies, type Copy, forgetRead, type Held, known, remember, trimmed } from "./pages.ts";

const keys = hosted(keysHost);

/** What is kept beside pages is remembered as if it were a page before them. */
const EXTENT = -1;

/** Which layout the pages, and what is kept beside them, are in: the first byte of the latter. */
const LAYOUT = 1;

/** The most bytes that say the format of a page. */
const MOST_MARKS = 6;

const NOTHING = new Uint8Array();

const EMPTY: Held = { format: FIRST, bytes: NOTHING };

/** A page, and what it is to hold. */
export type Written = readonly [page: number, held: Held];

const isOf = (page: number, start: number, end: number) => page >= start && page < end;

/** The entry of page 0 under `prefix`, up to the value that `marks` go before, whose length is not said. */
function entryOf(prefix: Uint8Array, marks: readonly number[]): Uint8Array {
  const entry = new Uint8Array(prefix.length + 12 + marks.length);
  new DataView(entry.buffer).setUint32(0, prefix.length + 4, true);
  entry.set(prefix, 4);
  entry.set(marks, prefix.length + 12);
  return entry;
}

/** What the database keeps as `kept`. */
function unmarked(kept: Uint8Array | undefined): Held {
  if (kept === undefined) {
    return EMPTY;
  }
  const [format, bytes] = split(kept);
  return { format, bytes };
}

/** The pages under a prefix. What it gives is not to be written to. */
export class Pages {
  readonly #pages: TypedMap<number, Uint8Array>;
  readonly #extent: TypedMap<true, Uint8Array>;
  readonly #name: string;
  readonly #prefix: Uint8Array;

  constructor(prefix: Uint8Array) {
    this.#prefix = prefix;
    // Without a name, so that a page is all of its bytes: the mark of its format is among them.
    const under = <K>(key: KeyType<K>) => new TypedMap(prefix, key.key, t.bytes.value, NOTHING);
    this.#pages = under(t.u32);
    this.#extent = under(t.empty);
    this.#name = String.fromCharCode(...prefix);
  }

  /** What is kept beside the pages, under the bare prefix. */
  get beside(): Held {
    const copy = this.#copy;
    return copy === undefined ? this.#beside() : (copy.now.get(EXTENT) ?? EMPTY);
  }

  /** The same, up to the zeros it ends in, as it was given to {@link putBeside}. */
  get extent(): Uint8Array {
    const { bytes } = this.beside;
    if (bytes.length > 0 && bytes[0] !== LAYOUT) {
      throw new Error(`it is kept in layout ${bytes[0]}, which this version of the SDK does not know`);
    }
    return bytes.subarray(1);
  }

  /** Has `bytes` be kept beside the pages, in `format`. */
  putBeside(bytes: Uint8Array, format: number): void {
    const some = trimmed(bytes);
    let held = NOTHING;
    if (some.length > 0) {
      held = new Uint8Array(some.length + 1);
      held[0] = LAYOUT;
      held.set(some, 1);
    }
    this.rewriteBeside({ format, bytes: held });
  }

  /** Has `held` be kept beside the pages, its layout among it. */
  rewriteBeside(held: Held): void {
    const copy = this.#copy;
    if (copy !== undefined) {
      copy.now.set(EXTENT, held);
      return;
    }
    if (held.bytes.length === 0) {
      db.delete(this.#extent, true);
    } else {
      db.put(this.#extent, true, mark(held.format, held.bytes));
    }
    remember(this.#name, EXTENT, held);
  }

  /** What `page` holds. */
  get(page: number): Held {
    const copy = this.#copy;
    if (copy !== undefined) {
      return copy.now.get(page) ?? EMPTY;
    }
    let held = known(this.#name, page);
    if (held === undefined) {
      held = unmarked(db.get(this.#pages, page));
      remember(this.#name, page, held);
    }
    return held;
  }

  /** Reads those of `pages` that are not known, all at once. */
  fetch(pages: number[]): void {
    if (this.#copy !== undefined) {
      return;
    }
    const asked = pages.filter((page) => known(this.#name, page) === undefined);
    if (asked.length > 0) {
      const held = db.getMany(this.#pages, asked);
      asked.forEach((page, at) => remember(this.#name, page, unmarked(held[at])));
    }
  }

  /** Has each page hold what is beside it, which is not to be written to again. */
  put(pages: readonly Written[], options?: db.PutOptions): void {
    const copy = this.#copy;
    const kept: Written[] = [];
    // There may be thousands, and the engine interprets this: to take an array apart by a pattern costs it
    // more than all else here.
    for (let at = 0; at < pages.length; at += 1) {
      const written = pages[at] as Written;
      const page = written[0];
      const held = written[1];
      const bytes = trimmed(held.bytes);
      const now = bytes === held.bytes ? held : { format: held.format, bytes };
      if (copy !== undefined) {
        copy.now.set(page, now);
        continue;
      }
      if (bytes.length === 0) {
        db.delete(this.#pages, page);
      } else {
        kept.push(now === held ? written : [page, now]);
      }
      remember(this.#name, page, now);
    }
    this.#store(kept, options?.expiresIn);
  }

  /** Has the database hold `pages`, none of which is empty. */
  #store(pages: readonly Written[], expiresIn?: number): void {
    if (pages.length === 0) {
      return;
    }
    // Each key and each value after its length, as the host takes many entries. What goes before a value is the
    // same but for the number of its page and for its length.
    const prefix = this.#prefix;
    let room = pages.length * (prefix.length + 12 + MOST_MARKS);
    for (let at = 0; at < pages.length; at += 1) {
      room += (pages[at] as Written)[1].bytes.length;
    }
    const packed = new Uint8Array(room);
    const view = new DataView(packed.buffer);
    let before: Uint8Array = NOTHING;
    let format: number | undefined;
    let to = 0;
    for (let at = 0; at < pages.length; at += 1) {
      const written = pages[at] as Written;
      const held = written[1];
      if (held.format !== format || format === FIRST) {
        format = held.format;
        before = entryOf(prefix, markOf(format, held.bytes));
      }
      packed.set(before, to);
      // As a key of 32 bits lies.
      view.setUint32(to + 4 + prefix.length, written[0]);
      const value = to + prefix.length + 12;
      to += before.length + held.bytes.length;
      view.setUint32(value - 4, to - value, true);
      packed.set(held.bytes, to - held.bytes.length);
    }
    const lives = expiresIn === undefined ? undefined : milliseconds(expiresIn);
    asking(() => keys.putPacked(packed.subarray(0, to), lives));
  }

  /** What each page in the database holds, by its number. */
  #all(): Map<number, Held> {
    const { start, end } = this.#pages.span({ gte: 0 }) as Span;
    const packed = asking(() => keys.entriesPacked(start, end, TOGETHER, "ascending"));
    const view = new DataView(packed.buffer, packed.byteOffset, packed.length);
    const pages = new Map<number, Held>();
    for (let at = 0; at < packed.length; ) {
      const key = at + 4 + view.getUint32(at, true);
      const value = key + 4 + view.getUint32(key, true);
      const held = packed.subarray(key + 4, value);
      // `unmarked` is the same, at a greater cost.
      pages.set(view.getUint32(key - 4), isMarked(held) ? unmarked(held) : { format: FIRST, bytes: held });
      at = value;
    }
    return pages;
  }

  /** The first page from `start` to before `end` that holds anything. */
  first(start: number, end: number): number | undefined {
    return db.range(this.#pages, { gte: start, lt: end, limit: 1 })[0]?.[0];
  }

  /** Drops the pages from `start` to before `end`. */
  drop(start: number, end: number): void {
    const copy = this.#copy;
    if (copy === undefined) {
      db.deleteRange(this.#pages, { gte: start, lt: end });
      forgetRead();
      return;
    }
    for (const page of copy.now.keys()) {
      if (isOf(page, start, end)) copy.now.delete(page);
    }
  }

  /**
   * Has `change` be made of a copy of them, of which there are to be no more than
   * {@link TOGETHER}, and which then stands for what the
   * database holds until it is {@link writeCopy written}. Where it throws, all is
   * as before.
   */
  change(change: () => void): void {
    const now = this.#all();
    const beside = this.#beside();
    if (beside.bytes.length > 0) {
      now.set(EXTENT, beside);
    }
    const copy: Copy = { stage: "changing", before: [...now.keys()], now };
    copies.set(this.#name, copy);
    try {
      change();
      copy.stage = "changed";
    } finally {
      if (copy.stage === "changing") copies.delete(this.#name);
    }
  }

  /** How far a change is that a copy of them is made for, if there is one. */
  get stage(): Copy["stage"] | undefined {
    return this.#copy?.stage;
  }

  /** Has the database hold what the copy does, all of it in `format`. */
  writeCopy(format: number): void {
    const copy = this.#copy;
    if (copy === undefined) {
      return;
    }
    copies.delete(this.#name);
    forgetRead();
    const pages: Written[] = [];
    copy.now.forEach((held, page) => {
      if (page !== EXTENT && held.bytes.length > 0) pages.push([page, { format, bytes: held.bytes }]);
    });
    this.#store(pages);
    for (const page of copy.before) {
      if (page !== EXTENT && !copy.now.get(page)?.bytes.length) db.delete(this.#pages, page);
    }
    const beside = copy.now.get(EXTENT) ?? EMPTY;
    this.rewriteBeside({ format, bytes: beside.bytes });
  }

  get #copy(): Copy | undefined {
    return copies.size === 0 ? undefined : copies.get(this.#name);
  }

  /** What the database keeps beside the pages. */
  #beside(): Held {
    let held = known(this.#name, EXTENT);
    if (held === undefined) {
      held = unmarked(db.get(this.#extent, true));
      remember(this.#name, EXTENT, held);
    }
    return held;
  }
}
