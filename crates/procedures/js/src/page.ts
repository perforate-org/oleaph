/**
 * One page of records, laid out byte for byte as `kept/records/page.rs` of the
 * Rust SDK says.
 */

import { type Held, PAGE } from "./pages.ts";

/** The bytes of a page before its body. */
export const HEAD = 36;

/** The most bytes that the body of a page is filled up to. */
const ROOM = PAGE - HEAD;

/** The most bytes that a page is taken to have whose end is zeros that are not kept. */
const LONGEST = 16 * 2 ** 20;

/** The most bytes of a varint. */
const VARINT = 10;

const HALF = 2 ** 32;

export const LITTLE = true;

export const NONE = new Uint8Array();

/** An unsigned integer of 64 bits, as a number: those of records and times are exact. */
export function long(view: DataView, at: number): number {
  return view.getUint32(at + 4, LITTLE) * HALF + view.getUint32(at, LITTLE);
}

export function putLong(view: DataView, at: number, value: number): void {
  view.setUint32(at, value % HALF, LITTLE);
  view.setUint32(at + 4, Math.floor(value / HALF), LITTLE);
}

/** How many bytes the varint of `value` takes. */
function varintLength(value: number): number {
  let length = 1;
  for (let rest = value; rest > 0x7f; rest = Math.floor(rest / 0x80)) {
    length += 1;
  }
  return length;
}

/** Puts `value` as a varint at `at`: where it ends. */
function putVarint(bytes: Uint8Array, at: number, value: number): number {
  let end = at;
  let rest = value;
  for (; rest > 0x7f; rest = Math.floor(rest / 0x80)) {
    bytes[end] = (rest % 0x80) + 0x80;
    end += 1;
  }
  bytes[end] = rest;
  return end + 1;
}

/** A page of records. Its places are bytes of the page, its head among them. */
export class Page {
  /** The format of the records that begin in it, to their ends. */
  readonly format: number;
  /** The number of the first record that begins in it, and how many do. */
  readonly first: number;
  count = 0;
  /** How often a change had it written again. */
  times = 0;
  /** The number after that of the last one. */
  next: number;
  /** Where the first does, and where the last ends. */
  begins = HEAD;
  end = HEAD;
  /** When the first came, and the last. */
  came = 0;
  last = 0;
  #bytes: Uint8Array;

  constructor(format: number, first: number, bytes: Uint8Array = new Uint8Array(PAGE)) {
    this.format = format;
    this.first = first;
    this.next = first;
    this.#bytes = bytes;
  }

  /** Its bytes, with more after those that it has. */
  get bytes(): Uint8Array {
    return this.#bytes;
  }

  /** The page that `held` encodes, without the zeros it ends in, if it is one: to be read, or also to be written. */
  static decode({ format, bytes: held }: Held, use: "read" | "write"): Page | undefined {
    if (held.length === 0) {
      return undefined;
    }
    let bytes = held;
    const length = held.length < HEAD ? 0 : new DataView(held.buffer, held.byteOffset).getUint32(16, LITTLE);
    const end = HEAD + Math.min(length, Math.max(held.length, LONGEST));
    if (use === "write" || held.length < end) {
      bytes = new Uint8Array(Math.max(PAGE, end, held.length));
      bytes.set(held);
    }
    const view = new DataView(bytes.buffer, bytes.byteOffset);
    const page = new Page(format, long(view, 0), bytes);
    page.count = view.getUint16(8, LITTLE);
    page.times = view.getUint16(10, LITTLE);
    page.next = page.first + page.count;
    page.begins = HEAD + view.getUint32(12, LITTLE);
    page.end = end;
    page.came = long(view, 20);
    page.last = long(view, 28);
    return page;
  }

  encode(): Held {
    const view = new DataView(this.#bytes.buffer, this.#bytes.byteOffset);
    putLong(view, 0, this.first);
    view.setUint16(8, this.count, LITTLE);
    view.setUint16(10, this.times, LITTLE);
    view.setUint32(12, this.begins - HEAD, LITTLE);
    view.setUint32(16, this.end - HEAD, LITTLE);
    putLong(view, 20, this.came);
    putLong(view, 28, this.last);
    return { format: this.format, bytes: this.#bytes.subarray(0, this.end) };
  }

  /** Whether nothing is in it. */
  get isBlank(): boolean {
    return this.count === 0 && this.end === HEAD;
  }

  /**
   * How many more pages a record of `length` bytes takes that comes at `now` and
   * begins in this one, or `undefined` when there is no room for its beginning.
   */
  runsOn(length: number, now: number): number | undefined {
    const at = this.end + varintLength(length) + varintLength(this.#after(now));
    return at > PAGE ? undefined : Math.ceil(Math.max(at + length - PAGE, 0) / ROOM);
  }

  /** Adds a record of `bytes` that comes at `now`, for whose beginning there is room: what of them is left for the pages after. */
  add(bytes: Uint8Array, now: number): Uint8Array {
    this.#begin(bytes.length, now);
    const room = PAGE - this.end;
    if (bytes.length <= room) {
      this.#put(bytes);
      return NONE;
    }
    this.#put(bytes.subarray(0, room));
    return bytes.subarray(room);
  }

  /** Adds a record of `length` bytes that came at `came`, of which `part` is to lie in this page, however long that is. */
  addPart(part: Uint8Array, length: number, came: number): void {
    this.#reserve(part.length + 2 * VARINT);
    this.#begin(length, came);
    this.#put(part);
  }

  /** Has the page, which is new, begin with `rest` of a record: what is left for the pages after. */
  runOn(rest: Uint8Array): Uint8Array {
    this.#put(rest.subarray(0, ROOM));
    this.begins = this.end;
    return rest.subarray(ROOM);
  }

  /** The page that is to hold its records in `format`: so far only the end of the one before. */
  anew(format: number): Page {
    return this.#rewritten(new Page(format, this.first), this.#bytes.subarray(HEAD, this.begins));
  }

  /** The same page with `part` as the end of the record before. */
  afterPart(part: Uint8Array): Page {
    const page = this.#rewritten(new Page(this.format, this.first), part);
    page.#put(this.#bytes.subarray(this.begins, this.end));
    [page.count, page.next, page.came, page.last] = [this.count, this.next, this.came, this.last];
    return page;
  }

  /** `page`, which takes the place of this one and begins with `part` of a record. */
  #rewritten(page: Page, part: Uint8Array): Page {
    page.times = (this.times + 1) % 2 ** 16;
    page.#put(part);
    page.begins = page.end;
    return page;
  }

  /** How much later than the last record one comes at `now`: the first says nothing of the one before the page. */
  #after(now: number): number {
    return this.count === 0 || now < this.last ? 0 : now - this.last;
  }

  /** Begins a record of `length` bytes that comes at `now`. */
  #begin(length: number, now: number): void {
    const after = this.#after(now);
    const at = this.end;
    if (this.count === 0) {
      this.begins = at;
      this.came = now;
      this.last = now;
    } else {
      this.last += after;
    }
    this.count += 1;
    this.next += 1;
    // Most take a byte each, and an app's engine is slow at what this does for each record.
    if (length < 0x80 && after < 0x80) {
      this.#bytes[at] = length;
      this.#bytes[at + 1] = after;
      this.end = at + 2;
    } else {
      this.end = putVarint(this.#bytes, putVarint(this.#bytes, at, length), after);
    }
  }

  #put(part: Uint8Array): void {
    this.#reserve(part.length);
    this.#bytes.set(part, this.end);
    this.end += part.length;
  }

  /** Has room for `more` bytes after those it has. */
  #reserve(more: number): void {
    const needed = this.end + more;
    if (needed > this.#bytes.length) {
      const bytes = new Uint8Array(Math.max(needed, 2 * this.#bytes.length));
      bytes.set(this.#bytes.subarray(0, this.end));
      this.#bytes = bytes;
    }
  }
}
