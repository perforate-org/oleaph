/** Volumes: bytes that an app lays out itself. */

import { type KeyType, t, type TypedMap } from "@oleaph/data";
import * as db from "./db.ts";
import { forget, known, PAGE, remember, trimmed } from "./pages.ts";
import { type Of, Scope, type ScopeKey, Standard } from "./scope.ts";

/** The pages a volume has: from `first` to before `end`. */
interface Extent {
  readonly first: number;
  readonly end: number;
}

/** A part of what is read or written: `length` bytes from byte `at` of `page`, the ones from `from` on of it all. */
interface Part {
  readonly page: number;
  readonly at: number;
  readonly from: number;
  readonly length: number;
}

/** Which pages a volume has is remembered as if it were a page before them. */
const EXTENT = -1;

const MOST_PAGES = 2 ** 32 - 1;

const NOTHING = new Uint8Array();

/** Bytes in pages of 4 KiB: what {@link defineVolume} defines. */
export class Volume implements Of<Volume> {
  /** How many bytes a page is. */
  static readonly PAGE = PAGE;

  readonly #scope: Scope;
  readonly #pages: TypedMap<number, Uint8Array>;
  readonly #extent: TypedMap<true, Uint8Array>;
  readonly #name: string;

  constructor(scope: Scope) {
    this.#scope = scope;
    this.#pages = scope.holding(Standard.volume, t.u32, t.bytes);
    this.#extent = scope.holding(Standard.volume, t.empty, t.bytes);
    this.#name = String.fromCharCode(...this.#pages.prefix);
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): Volume {
    return new Volume(this.#scope.of(...key));
  }

  inPlot<P>(type: KeyType<P>, plot: P): Volume {
    return new Volume(this.#scope.inPlot(type, plot));
  }

  /** The prefix of its keys. */
  get prefix(): Uint8Array {
    return this.#pages.prefix;
  }

  /** How many pages it has, those dropped included: none before it grows. */
  get size(): number {
    return this.#has().end;
  }

  /** Adds `pages` pages of zeros at its end: how many it had. */
  grow(pages: number): number {
    const { first, end } = this.#has();
    if (!Number.isSafeInteger(pages) || pages < 0 || end + pages > MOST_PAGES) {
      throw new RangeError(`a volume of ${end} pages does not grow by ${pages}`);
    }
    if (pages > 0) {
      this.#have({ first, end: end + pages });
    }
    return end;
  }

  /** The `length` bytes from `offset` on. */
  read(offset: number, length: number): Uint8Array {
    const parts = this.#parts(offset, length);
    this.#fetch(parts.map(({ page }) => page));
    const bytes = new Uint8Array(length);
    for (const { page, at, from, length } of parts) {
      bytes.set(this.#held(page).subarray(at, at + length), from);
    }
    return bytes;
  }

  /** Writes `bytes` from `offset` on. */
  write(offset: number, bytes: Uint8Array): void {
    const parts = this.#parts(offset, bytes.length);
    this.#fetch(parts.filter(({ length }) => length < PAGE).map(({ page }) => page));
    const kept: Array<[number, Uint8Array]> = [];
    const zeros: Array<[number, Uint8Array]> = [];
    for (const { page, at, from, length } of parts) {
      const old = length < PAGE ? this.#held(page) : NOTHING;
      const written = new Uint8Array(Math.max(old.length, at + length));
      written.set(old);
      written.set(bytes.subarray(from, from + length), at);
      const held = trimmed(written);
      (held.length > 0 ? kept : zeros).push([page, held]);
    }
    if (kept.length > 0) {
      db.putMany(this.#pages, kept);
    }
    remember(this.#name, kept);
    for (const [page] of zeros) {
      db.delete(this.#pages, page);
    }
    remember(this.#name, zeros);
  }

  /**
   * Drops the pages before `page` and frees their room: no other page moves,
   * and no read or write reaches them any more.
   */
  dropBefore(page: number): void {
    const { first, end } = this.#has();
    if (!Number.isSafeInteger(page) || page < 0 || page > end) {
      throw new RangeError(`page ${page} is not in a volume of ${end}`);
    }
    if (page > first) {
      this.#have({ first: page, end });
      db.deleteRange(this.#pages, { gte: first, lt: page });
      forget();
    }
  }

  /** What `page` holds, once it is fetched. */
  #held(page: number): Uint8Array {
    return known(this.#name, page) ?? db.get(this.#pages, page) ?? NOTHING;
  }

  /** Reads those of `pages` that are not known, all at once. */
  #fetch(pages: number[]): void {
    const asked = pages.filter((page) => known(this.#name, page) === undefined);
    if (asked.length > 0) {
      const held = db.getMany(this.#pages, asked);
      remember(
        this.#name,
        asked.map((page, at) => [page, held[at] ?? NOTHING]),
      );
    }
  }

  #has(): Extent {
    let held = known(this.#name, EXTENT);
    if (held === undefined) {
      held = db.get(this.#extent, true) ?? NOTHING;
      remember(this.#name, [[EXTENT, held]]);
    }
    const whole = new Uint8Array(8);
    whole.set(held);
    const words = new DataView(whole.buffer);
    return { first: words.getUint32(4, true), end: words.getUint32(0, true) };
  }

  #have({ first, end }: Extent): void {
    const words = new DataView(new ArrayBuffer(8));
    words.setUint32(0, end, true);
    words.setUint32(4, first, true);
    const held = trimmed(new Uint8Array(words.buffer));
    db.put(this.#extent, true, held);
    remember(this.#name, [[EXTENT, held]]);
  }

  /** The parts that the `length` bytes from `offset` on have in each page. */
  #parts(offset: number, length: number): Part[] {
    const { first, end } = this.#has();
    const whole = Number.isSafeInteger(offset) && Number.isSafeInteger(length) && length >= 0;
    if (!whole || offset < first * PAGE || offset + length > end * PAGE) {
      throw new RangeError(`${length} bytes from ${offset} on are not all in pages ${first} to ${end}`);
    }
    const parts: Part[] = [];
    for (let from = 0; from < length; ) {
      const at = (offset + from) % PAGE;
      const part = { page: (offset + from - at) / PAGE, at, from, length: Math.min(length - from, PAGE - at) };
      parts.push(part);
      from += part.length;
    }
    return parts;
  }
}

/**
 * The volume named `name`: bytes that an app lays out itself, in pages of
 * 4 KiB, for a structure that maps do not make well. It is read and written at
 * any byte, and grows by pages, of zeros at first.
 *
 * ```ts
 * const text = defineVolume("text");
 * if (text.size === 0) text.grow(1);
 * text.write(100, new TextEncoder().encode("hello"));
 * text.read(100, 5);
 * ```
 *
 * A read or a write that is not all in its pages throws a `RangeError`, and
 * writes nothing.
 */
export function defineVolume(name: string): Volume {
  return new Volume(Scope.named(name));
}
