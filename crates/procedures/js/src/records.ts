/**
 * Records in the order they came, one after another over pages: laid out byte
 * for byte as `kept/records.rs` and `kept/records/page.rs` of the Rust SDK say.
 */

import type { Standard } from "@oleaph/data/wire";
import type { PutOptions } from "./db.ts";
import { type Held, Pages } from "./paged.ts";
import { PAGE } from "./pages.ts";
import type { Scope } from "./scope.ts";

/** The bytes of a page before its body. */
const HEAD = 30;

/** The most bytes of a varint. */
const VARINT = 10;

const HALF = 2 ** 32;

const LITTLE = true;

const NONE = new Uint8Array();

/** An unsigned integer of 64 bits, as a number: those of records and times are exact. */
function long(view: DataView, at: number): number {
  return view.getUint32(at + 4, LITTLE) * HALF + view.getUint32(at, LITTLE);
}

function putLong(view: DataView, at: number, value: number): void {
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

/** The pages that were decoded to be read, by what is held of them: decoding takes as long as all else of a small read. */
const decoded = new WeakMap<Uint8Array, Page>();

/** A page of records. Its places are bytes of the page, its head among them. */
class Page {
  /** The number of the first record that begins in it, and how many do. */
  readonly first: number;
  count = 0;
  /** The number after that of the last one. */
  next: number;
  /** Where the first does, and where the last ends. */
  begins = HEAD;
  end = HEAD;
  /** When the first came, and the last. */
  came = 0;
  last = 0;
  readonly bytes: Uint8Array;

  constructor(first: number, bytes: Uint8Array) {
    this.first = first;
    this.next = first;
    this.bytes = bytes;
  }

  /** The page that `held` encodes, without the zeros it ends in, if it is one: to be read, or also to be written. */
  static decode(held: Uint8Array, use: "read" | "write"): Page | undefined {
    if (held.length === 0) {
      return undefined;
    }
    let bytes = held;
    const end = held.length < HEAD ? HEAD : HEAD + new DataView(held.buffer, held.byteOffset).getUint16(12, LITTLE);
    if (use === "write" || held.length < end) {
      bytes = new Uint8Array(PAGE);
      bytes.set(held);
    }
    const view = new DataView(bytes.buffer, bytes.byteOffset);
    const page = new Page(long(view, 0), bytes);
    page.count = view.getUint16(8, LITTLE);
    page.next = page.first + page.count;
    page.begins = HEAD + view.getUint16(10, LITTLE);
    page.end = HEAD + view.getUint16(12, LITTLE);
    page.came = long(view, 14);
    page.last = long(view, 22);
    return page;
  }

  encode(): Uint8Array {
    const view = new DataView(this.bytes.buffer, this.bytes.byteOffset);
    putLong(view, 0, this.first);
    view.setUint16(8, this.count, LITTLE);
    view.setUint16(10, this.begins - HEAD, LITTLE);
    view.setUint16(12, this.end - HEAD, LITTLE);
    putLong(view, 14, this.came);
    putLong(view, 22, this.last);
    return this.bytes.subarray(0, this.end);
  }

  /** Adds a record of `bytes` that comes at `now`: what of them is left for the pages after, if there is room for its beginning. */
  add(bytes: Uint8Array, now: number): Uint8Array | undefined {
    const { length } = bytes;
    const last = now > this.last ? now : this.last;
    const after = this.count === 0 ? 0 : last - this.last;
    const at = this.end;
    // Most take a byte each, and an app's engine is slow at what this does for each record.
    const short = length < 0x80 && after < 0x80;
    if (at + (short ? 2 : varintLength(length) + varintLength(after)) > PAGE) {
      return undefined;
    }
    if (this.count === 0) {
      this.begins = at;
      this.came = last;
    }
    this.count += 1;
    this.next += 1;
    this.last = last;
    if (short) {
      this.bytes[at] = length;
      this.bytes[at + 1] = after;
      this.end = at + 2;
    } else {
      this.end = putVarint(this.bytes, putVarint(this.bytes, at, length), after);
    }
    return this.#fill(bytes);
  }

  /** Has the page, which is new, begin with `rest` of a record: what is left for the pages after. */
  runOn(rest: Uint8Array): Uint8Array {
    const left = this.#fill(rest);
    this.begins = this.end;
    return left;
  }

  /** Appends as much of `bytes` as there is room for: the rest. */
  #fill(bytes: Uint8Array): Uint8Array {
    const room = PAGE - this.end;
    if (bytes.length <= room) {
      this.bytes.set(bytes, this.end);
      this.end += bytes.length;
      return NONE;
    }
    this.bytes.set(bytes.subarray(0, room), this.end);
    this.end = PAGE;
    return bytes.subarray(room);
  }
}

/** What is known of records beside their pages. */
export interface State {
  /** The pages there are: those that expired may be among them. */
  start: number;
  end: number;
  /** The number after the last record's. */
  next: number;
  /** The first record of a queue: its number, and its place in the first page. */
  head: number;
  at: number;
}

/** The records from a place on, read one after another. */
export class Walk {
  readonly #records: Records;
  readonly #end: number;
  /** The page after the one at hand. */
  #after: number;
  #page: Page | undefined;
  /** Where the next record is in the page. */
  #at = 0;
  /** The number of the next record. */
  number = 0;
  /** When the record before it in the page came, or for the first when that did. */
  #before = 0;
  /** When the record that was read last came. */
  came = 0;

  constructor(records: Records, start: number, end: number) {
    this.#records = records;
    this.#after = start;
    this.#end = end;
    this.#turn();
    this.#settle();
  }

  /** The page of the next record, and its place there, if there is one. */
  get place(): [page: number, at: number] | undefined {
    return this.#page && [this.#after - 1, this.#at - HEAD];
  }

  /** Has the next record be `number`, at `at` of the page at hand. */
  from(number: number, at: number): this {
    this.number = number;
    this.#at = at + HEAD;
    return this;
  }

  /** Goes on to the record `number`, if that is after the next. */
  skipTo(number: number): this {
    while (this.#page !== undefined && this.number < number) {
      const page = this.#page;
      const { bytes } = page;
      const to = Math.min(number, page.next);
      let at = this.#at;
      let before = this.#before;
      for (let next = this.number; next < to; next += 1) {
        const length = bytes[at] as number;
        const after = bytes[at + 1] as number;
        if (length < 0x80 && after < 0x80) {
          at += 2 + length;
          before += after;
        } else {
          this.#at = at;
          this.#before = before;
          at = this.#begun(page) + this.#at;
          before = this.#before;
        }
      }
      this.number = to;
      this.#at = at;
      this.#before = before;
      this.#settle();
    }
    return this;
  }

  /** The bytes of the next record, if its number is before `end`. */
  step(end: number): Uint8Array | undefined {
    let page = this.#page;
    const { number } = this;
    if (page === undefined || number >= end) {
      return undefined;
    }
    const length = this.#begun(page);
    this.came = this.#before;
    const start = this.#at;
    const after = start + length;
    this.number = number + 1;
    this.#at = after;
    if (after <= page.end) {
      const whole = page.bytes.subarray(start, after);
      if (number + 1 >= page.next) {
        this.#settle();
      }
      return whole;
    }
    const bytes = new Uint8Array(length);
    let read = page.end - start;
    bytes.set(page.bytes.subarray(start, page.end));
    while (read < length) {
      this.#turn();
      page = this.#page;
      if (page === undefined) {
        throw new Error("a record ends too soon");
      }
      const part = page.bytes.subarray(HEAD, Math.min(HEAD + length - read, page.begins));
      bytes.set(part, read);
      read += part.length;
    }
    this.#settle();
    return bytes;
  }

  /** Reads what the next record begins with, and goes on to its bytes: how many it has. */
  #begun(page: Page): number {
    const at = this.#at;
    const length = page.bytes[at] ?? 0;
    const after = page.bytes[at + 1] ?? 0;
    if (length < 0x80 && after < 0x80) {
      this.#at = at + 2;
      this.#before += after;
      return length;
    }
    const long = this.#varint(page.bytes);
    this.#before += this.#varint(page.bytes);
    return long;
  }

  #varint(bytes: Uint8Array): number {
    let byte = bytes[this.#at] ?? 0;
    this.#at += 1;
    if (byte < 0x80) {
      return byte;
    }
    let value = byte - 0x80;
    for (let [unit, read] = [0x80, 1]; byte >= 0x80 && read < VARINT; [unit, read] = [unit * 0x80, read + 1]) {
      byte = bytes[this.#at] ?? 0;
      this.#at += 1;
      value += (byte % 0x80) * unit;
    }
    return value;
  }

  /** Turns pages until the next record begins in the one at hand. */
  #settle(): void {
    while (this.#page !== undefined && this.number >= this.#page.next) {
      this.#turn();
    }
  }

  /** Turns to the next page there is. */
  #turn(): void {
    this.#page = undefined;
    while (this.#page === undefined && this.#after < this.#end) {
      this.#page = this.#records.page(this.#after);
      this.#after = this.#page === undefined ? this.#records.living(this.#after, this.#end) : this.#after + 1;
    }
    if (this.#page !== undefined) {
      this.number = this.#page.first;
      this.#at = this.#page.begins;
      this.#before = this.#page.came;
    }
  }
}

/** The records under a prefix. */
export class Records {
  readonly #pages: Pages;

  constructor(scope: Scope, standard: (typeof Standard)[keyof typeof Standard]) {
    this.#pages = new Pages(scope, standard);
  }

  get prefix(): Uint8Array {
    return this.#pages.prefix;
  }

  get state(): State {
    const whole = new Uint8Array(26);
    whole.set(this.#pages.extent);
    const view = new DataView(whole.buffer);
    const state = {
      start: view.getUint32(4, LITTLE),
      end: view.getUint32(0, LITTLE),
      next: long(view, 8),
      head: long(view, 16),
      at: view.getUint16(24, LITTLE),
    };
    // A record that took no new page is told of by the last alone.
    const last = state.end > state.start ? this.page(state.end - 1) : undefined;
    state.next = last?.next ?? state.next;
    return state;
  }

  set state({ start, end, next, head, at }: State) {
    const view = new DataView(new ArrayBuffer(26));
    view.setUint32(0, end, LITTLE);
    view.setUint32(4, start, LITTLE);
    putLong(view, 8, next);
    putLong(view, 16, head);
    view.setUint16(24, at, LITTLE);
    this.#pages.extent = new Uint8Array(view.buffer);
  }

  /** The page `at`, unless it expired. */
  page(at: number): Page | undefined {
    const held = this.#pages.get(at);
    let page = decoded.get(held);
    if (page === undefined) {
      page = Page.decode(held, "read");
      if (page !== undefined) {
        decoded.set(held, page);
      }
    }
    return page;
  }

  /** The first page from `start` to before `end` that has not expired, or the end. */
  living(start: number, end: number): number {
    return this.#pages.first(start, end) ?? end;
  }

  /**
   * Adds `values`, which come at `now`, after the last record of `state`: how
   * many pages that took.
   */
  append(state: State, values: readonly Uint8Array[], now: number, options?: PutOptions): number {
    const had = state.end;
    let at = had - 1;
    const last = had > state.start ? Page.decode(this.#pages.get(at), "write") : undefined;
    if (last === undefined) {
      at = had;
    }
    let page = last ?? new Page(state.next, new Uint8Array(PAGE));
    const written: Held[] = [];
    const turned = (full: Page): Page => {
      written.push([at, full.encode()]);
      at += 1;
      return new Page(state.next, new Uint8Array(PAGE));
    };
    values.forEach((bytes) => {
      let rest = page.add(bytes, now);
      if (rest === undefined) {
        page = turned(page);
        rest = page.add(bytes, now) ?? NONE;
      }
      state.next += 1;
      while (rest.length > 0) {
        page = turned(page);
        rest = page.runOn(rest);
      }
    });
    written.push([at, page.encode()]);
    this.#pages.put(written, options);
    state.end = at + 1;
    return state.end - had;
  }

  /** Lets go of the pages before `start`, and keeps `state`. */
  release(state: State, start: number): void {
    const from = state.start;
    state.start = start;
    this.state = state;
    if (from < start) {
      this.#pages.drop(from, start);
    }
  }

  /** Lets go of every record and of their numbers, so that nothing is left. */
  erase(): void {
    const { start, end } = this.state;
    this.state = { start: 0, end: 0, next: 0, head: 0, at: 0 };
    if (start < end) {
      this.#pages.drop(start, end);
    }
  }

  /** Lets go of every record. */
  clear(): void {
    const { end, next } = this.state;
    this.release({ start: this.state.start, end, next, head: next, at: 0 }, end);
  }

  /** The records from `number` on, or from the first there is after it. */
  from({ start, end, next }: State, number: number): Walk {
    const first = end > start ? this.#find(start, end - 1, next, number) : end;
    return new Walk(this, first, end).skipTo(number);
  }

  /** The page in which the record `number` begins: as `Records::find` of the Rust SDK looks for it. */
  #find(start: number, last: number, next: number, number: number): number {
    let [low, before, high, end] = [0, 0, last, next];
    for (let looks = 0; Math.max(low, start) < high; looks += 1) {
      const least = Math.max(low, start);
      const evenly = low + Math.floor(((number - before) * (high - low)) / Math.max(end - before, 1));
      const at = looks < 3 || looks % 2 === 0 ? Math.min(Math.max(evenly, least), high - 1) : Math.floor((least + high - 1) / 2);
      const page = this.page(at);
      if (page === undefined) {
        low = at + 1;
      } else if (number < page.first) {
        [high, end] = [at, page.first];
      } else if (number < page.next) {
        return at;
      } else {
        [low, before] = [at + 1, page.next];
      }
    }
    return high;
  }
}
