/** Volumes: bytes that an app lays out itself. */

import { type KeyType, t, type TypedMap } from "@oleaph/data";
import { Standard, TOGETHER } from "@oleaph/data/wire";
import { type Formats, formatsOf, type Paged } from "./formats.ts";
import { Pages, type Written } from "./paged.ts";
import { type Held, PAGE } from "./pages.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";

/** The pages a volume has: from `first` to before `end`. */
interface Extent {
  readonly first: number;
  readonly end: number;
}

const MOST_PAGES = 2 ** 32 - 1;

/** Bytes in pages of 4 KiB: what {@link defineVolume} defines. */
export class Volume implements Of<Volume>, Paged<Uint8Array> {
  /** How many bytes a page is. */
  static readonly PAGE = PAGE;

  readonly #scope: Scope;
  readonly #pages: Pages;
  #known: Formats<Uint8Array> | undefined;
  #latest: number | undefined;
  /** What said the pages that {@link #extends} holds. */
  #said: Held | undefined;
  #extends: Extent = { first: 0, end: 0 };
  /** @internal */
  readonly held: TypedMap<number, Uint8Array>;

  constructor(scope: Scope) {
    this.#scope = scope;
    this.held = scope.holding(Standard.volume, t.u32, t.bytes);
    this.#pages = new Pages(this.held.prefix);
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): Volume {
    return this.over(this.#scope.of(...key));
  }

  inPlot<P>(type: KeyType<P>, plot: P): Volume {
    return this.over(this.#scope.inPlot(type, plot));
  }

  /** @internal */
  over(scope: Scope): Volume {
    return new Volume(scope);
  }

  /** @internal Has all of it be as the newest change makes it, whatever page is asked for. */
  rewrite(page: number | undefined): void {
    this.#renew("write");
    if (page === undefined) {
      return;
    }
    // One that the volume does not have any more is left alone by that.
    const { format, bytes } = this.#pages.get(page);
    if (bytes.length > 0 && format !== this.#newest) {
      this.#pages.put([[page, this.#anew(bytes)]]);
    }
  }

  /** The prefix of its keys. */
  get prefix(): Uint8Array {
    return this.held.prefix;
  }

  /** How many pages it has, those dropped included: none before it grows. */
  get size(): number {
    return this.#has("read").end;
  }

  /** Adds `pages` pages of zeros at its end: how many it had. */
  grow(pages: number): number {
    const { first, end } = this.#has("write");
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
    const pages = this.#pages;
    this.#within(this.#has("read"), offset, length);
    const end = offset + length;
    const asked: number[] = [];
    for (let page = Math.floor(offset / PAGE); page * PAGE < end; page += 1) {
      asked.push(page);
    }
    pages.fetch(asked);
    const bytes = new Uint8Array(length);
    for (const page of asked) {
      const start = page * PAGE;
      const held = pages.get(page).bytes;
      if (start >= offset && start + PAGE <= end) {
        bytes.set(held, start - offset);
      } else {
        bytes.set(held.subarray(Math.max(offset - start, 0), end - start), Math.max(start - offset, 0));
      }
    }
    return bytes;
  }

  /** Writes `bytes` from `offset` on. */
  write(offset: number, bytes: Uint8Array): void {
    this.#within(this.#has("write"), offset, bytes.length);
    if (bytes.length === 0) {
      return;
    }
    const end = offset + bytes.length;
    const format = this.#newest;
    // The first and the last may keep some of what they hold.
    const kept = [Math.floor(offset / PAGE), Math.floor((end - 1) / PAGE)];
    this.#pages.fetch(kept.filter((page) => page * PAGE < offset || (page + 1) * PAGE > end));
    const written: Written[] = [];
    for (let page = kept[0] as number; page * PAGE < end; page += 1) {
      const start = page * PAGE;
      const from = Math.max(offset - start, 0);
      const to = Math.min(end - start, PAGE);
      let held = bytes.slice(start + from - offset, start + to - offset);
      if (held.length < PAGE) {
        const old = this.#pages.get(page).bytes;
        const part = held;
        held = new Uint8Array(Math.max(old.length, to));
        held.set(old);
        held.set(part, from);
      }
      written.push([page, { format, bytes: held }]);
    }
    this.#pages.put(written);
  }

  /**
   * Drops the pages before `page` and frees their room: no other page moves,
   * and no read or write reaches them any more.
   */
  dropBefore(page: number): void {
    const { first, end } = this.#has("write");
    if (!Number.isSafeInteger(page) || page < 0 || page > end) {
      throw new RangeError(`page ${page} is not in a volume of ${end}`);
    }
    if (page > first) {
      this.#have({ first: page, end });
      this.#pages.drop(first, page);
    }
  }

  /** Which pages it has, once its bytes are as the app knows them: in the database, if it is to be written. */
  #has(use: "read" | "write"): Extent {
    this.#renew(use);
    return this.#extent;
  }

  /** Which pages it has, whatever its bytes are. */
  get #extent(): Extent {
    const held = this.#pages.beside;
    if (held !== this.#said) {
      const whole = new Uint8Array(8);
      whole.set(this.#pages.extent);
      const words = new DataView(whole.buffer);
      this.#said = held;
      this.#extends = { first: words.getUint32(4, true), end: words.getUint32(0, true) };
    }
    return this.#extends;
  }

  #have({ first, end }: Extent): void {
    const words = new DataView(new ArrayBuffer(8));
    words.setUint32(0, end, true);
    words.setUint32(4, first, true);
    this.#pages.putBeside(new Uint8Array(words.buffer), this.#newest);
  }

  /** The formats its bytes may be in, which an app says once it has made it. */
  get #formats(): Formats<Uint8Array> {
    this.#known ??= formatsOf(this.held);
    return this.#known;
  }

  /** The format that the newest change makes: no change of a volume has a way back. */
  get #newest(): number {
    this.#latest ??= this.#formats.at(() => Infinity);
    return this.#latest;
  }

  #anew(bytes: Uint8Array): Held {
    return { format: this.#newest, bytes };
  }

  #renew(use: "read" | "write"): void {
    const pages = this.#pages;
    if (pages.stage === "changing") {
      // The change itself asks.
      return;
    }
    if (pages.stage === undefined) {
      const { format, bytes } = pages.beside;
      const newest = this.#newest;
      if (bytes.length === 0 || format === newest) {
        return;
      }
      const due = this.#formats.since(format);
      if (this.#extent.end > TOGETHER) {
        throw new RangeError("a volume of more than 16 MiB is not written again at once");
      }
      pages.change(() => {
        for (const { how } of due) {
          if (typeof how === "object") how.up(this);
        }
      });
    }
    if (use === "write") {
      pages.writeCopy(this.#newest);
    }
  }

  /** Fails unless the `length` bytes from `offset` on are all in its pages. */
  #within({ first, end }: Extent, offset: number, length: number): void {
    const whole = Number.isSafeInteger(offset) && Number.isSafeInteger(length) && length >= 0;
    if (!whole || offset < first * PAGE || offset + length > end * PAGE) {
      throw new RangeError(`${length} bytes from ${offset} on are not all in pages ${first} to ${end}`);
    }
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
