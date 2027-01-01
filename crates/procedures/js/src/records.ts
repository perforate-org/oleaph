/**
 * Records in the order they came, one after another over pages: laid out byte
 * for byte as `kept/records.rs` of the Rust SDK says.
 */

import type { TypedMap } from "@oleaph/data";
import { TOGETHER } from "@oleaph/data/wire";
import { writing } from "./data.ts";
import type { PutOptions } from "./db.ts";
import { FIRST, type Formats, formatsOf } from "./formats.ts";
import { HEAD, LITTLE, long, NONE, Page, putLong } from "./page.ts";
import { Pages, type Written } from "./paged.ts";
import type { Held } from "./pages.ts";

/** The most bytes of a varint. */
const VARINT = 10;

/** The pages that were decoded to be read, by what is held of them: decoding takes as long as all else of a small read. */
const decoded = new WeakMap<Held, Page>();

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
  /** How often that page had been written again then: later, the record is looked for. */
  times: number;
}

/** The records from a place on, read one after another. */
export class Walk {
  readonly #records: Records<unknown>;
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
  /** When the record that was read last came, and the format that it is in. */
  came = 0;
  format = FIRST;
  /** How many bytes of it lie in each page, if not all in one. */
  lies: number[] | undefined;

  constructor(records: Records<unknown>, start: number, end: number) {
    this.#records = records;
    this.#after = start;
    this.#end = end;
    this.#turn();
    this.#settle();
  }

  /** The page of the next record, its place there, and how often the page was written again, if there is one. */
  get place(): { page: number; at: number; times: number } | undefined {
    return this.#page && { page: this.#after - 1, at: this.#at - HEAD, times: this.#page.times };
  }

  /** Goes on to the first record of a queue. */
  toFront({ head, at, times }: State): this {
    if (this.#page?.times !== times) {
      return this.skipTo(head);
    }
    this.number = head;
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
    this.format = page.format;
    const start = this.#at;
    const after = start + length;
    this.number = number + 1;
    this.#at = after;
    if (after <= page.end) {
      this.lies = undefined;
      const whole = page.bytes.subarray(start, after);
      if (number + 1 >= page.next) {
        this.#settle();
      }
      return whole;
    }
    const bytes = new Uint8Array(length);
    let read = page.end - start;
    const lies = [read];
    this.lies = lies;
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
      lies.push(part.length);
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

/** The records whose pages are under the prefix of a map, as which each is kept. */
export class Records<V> {
  readonly #pages: Pages;
  readonly #values: TypedMap<number, V>;
  #known: Formats<V> | undefined;

  constructor(values: TypedMap<number, V>) {
    this.#pages = new Pages(values.prefix);
    this.#values = values;
  }

  /** The formats they may be in, which an app says once it has made what keeps them. */
  get #formats(): Formats<V> {
    this.#known ??= formatsOf(this.#values);
    return this.#known;
  }

  /** The value of a record of `bytes` in `format`. */
  value(format: number, bytes: Uint8Array): V {
    return this.#formats.read(format, bytes);
  }

  get state(): State {
    const whole = new Uint8Array(30);
    whole.set(this.#pages.extent);
    const view = new DataView(whole.buffer);
    const state = {
      start: view.getUint32(4, LITTLE),
      end: view.getUint32(0, LITTLE),
      next: long(view, 8),
      head: long(view, 16),
      at: view.getUint32(24, LITTLE),
      times: view.getUint16(28, LITTLE),
    };
    // A record that took no new page is told of by the last alone.
    const last = state.end > state.start ? this.page(state.end - 1) : undefined;
    state.next = last?.next ?? state.next;
    return state;
  }

  set state({ start, end, next, head, at, times }: State) {
    const view = new DataView(new ArrayBuffer(30));
    view.setUint32(0, end, LITTLE);
    view.setUint32(4, start, LITTLE);
    putLong(view, 8, next);
    putLong(view, 16, head);
    view.setUint32(24, at, LITTLE);
    view.setUint16(28, times, LITTLE);
    this.#pages.putBeside(new Uint8Array(view.buffer), this.#formats.at(writing));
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
  append(state: State, values: readonly V[], now: number, options?: PutOptions): number {
    const had = state.end;
    const format = this.#formats.at(writing);
    const last = had > state.start ? Page.decode(this.#pages.get(had - 1), "write") : undefined;
    let at = last === undefined ? had : had - 1;
    let page = last ?? new Page(format, state.next);
    if (page.format !== format) {
      // No record runs on past the last page, so that one is all.
      page = this.#anew(at, page, format)[0];
    }
    const written: Written[] = [];
    const turnTo = (next: number): void => {
      if (!page.isBlank) {
        written.push([at, page.encode()]);
      }
      [at, page] = [next, new Page(format, page.next)];
    };
    const formats = this.#formats;
    values.forEach((value) => {
      const bytes = formats.lay(value, format);
      const begins = begun(page, at, bytes.length, now);
      if (begins !== at) {
        turnTo(begins);
      }
      for (let rest = page.add(bytes, now); rest.length > 0; rest = page.runOn(rest)) {
        turnTo(at + 1);
      }
      state.next += 1;
    });
    written.push([at, page.encode()]);
    this.#pages.put(written, options);
    state.end = at + 1;
    return state.end - had;
  }

  /**
   * Has what `at` holds, or what lies beside the pages for none, be in the
   * format of what is written as the app writes `writing`. A record keeps its
   * number, and lies in the pages that it did: `kept/records/rewritten.rs` of
   * the Rust SDK says how.
   */
  rewrite(at: number | undefined, writing: number): void {
    const format = this.#formats.at(() => writing);
    if (at === undefined) {
      this.#pages.rewriteBeside({ ...this.#pages.beside, format });
      return;
    }
    const was = this.page(at);
    if (was !== undefined && was.format !== format) {
      const [page, after] = this.#anew(at, was, format);
      this.#pages.put([[at, page.encode()], ...after.map(([at, page]): Written => [at, page.encode()])]);
    }
  }

  /** `page`, which lies at `at`, with its records in `format`, and the pages after it that hold the rest of its last one. */
  #anew(at: number, page: Page, format: number): [Page, [number, Page][]] {
    const now = page.anew(format);
    const after: [number, Page][] = [];
    const walk = new Walk(this, at, (Math.floor(at / TOGETHER) + 1) * TOGETHER);
    while (walk.number < page.next) {
      const bytes = walk.step(page.next) as Uint8Array;
      const lies = walk.lies ?? [bytes.length];
      const anew = this.#formats.lay(this.#formats.read(page.format, bytes), format);
      const [first, ...rest] = divided(anew, lies) as [Uint8Array, ...Uint8Array[]];
      now.addPart(first, anew.length, walk.came);
      // Only the last record goes on in others.
      rest.forEach((part, more) => {
        const beyond = at + 1 + more;
        after.push([beyond, (this.page(beyond) as Page).afterPart(part)]);
      });
    }
    return [now, after];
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
    this.state = { start: 0, end: 0, next: 0, head: 0, at: 0, times: 0 };
    if (start < end) {
      this.#pages.drop(start, end);
    }
  }

  /** Lets go of every record. */
  clear(): void {
    const { end, next } = this.state;
    this.release({ start: this.state.start, end, next, head: next, at: 0, times: 0 }, end);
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
      let found = at;
      let page = this.page(at);
      if (page === undefined) {
        // It expired, or holds nothing as the records before it end too near to where those pages end that lie together.
        found = this.living(at + 1, high);
        page = found < high ? this.page(found) : undefined;
      }
      const [first, after] = page === undefined ? [end, end] : [page.first, page.next];
      if (number < first) {
        [high, end] = [at, first];
      } else if (number < after) {
        return found;
      } else {
        [low, before] = [found + 1, after];
      }
    }
    return high;
  }
}

/**
 * The page in which a record of `length` bytes is to begin that comes at `now`
 * after those of `page`, which lies at `at`: one from which it does not run on
 * past the pages that lie together.
 */
function begun(page: Page, at: number, length: number, now: number): number {
  const fits = (at: number, runsOn: number) => (at % TOGETHER) + runsOn < TOGETHER;
  const runsOn = page.runsOn(length, now);
  if (runsOn !== undefined && fits(at, runsOn)) {
    return at;
  }
  const anew = new Page(page.format, page.next, NONE).runsOn(length, now) as number;
  if (!fits(0, anew)) {
    throw new RangeError(`a record of ${length} bytes is too long: one is of less than 16 MiB`);
  }
  return fits(at + 1, anew) ? at + 1 : Math.ceil((at + 1) / TOGETHER) * TOGETHER;
}

/** `bytes` in as many parts as `lies` has, each as large a part of it as that says. */
function divided(bytes: Uint8Array, lies: readonly number[]): Uint8Array[] {
  const all = Math.max(lies.reduce((sum, length) => sum + length, 0), 1);
  let before = 0;
  let from = 0;
  return lies.map((length, at) => {
    before += length;
    const end = at === lies.length - 1 ? bytes.length : Math.floor((bytes.length * before) / all);
    const part = bytes.subarray(from, end);
    from = end;
    return part;
  });
}
