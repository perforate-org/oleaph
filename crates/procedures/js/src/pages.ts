/**
 * The pages of volumes that a call has read or written, so that it asks the
 * database for none twice: `area/pages.rs` of the Rust SDK says why that is
 * sound. An instance of an app serves one call.
 */

/** How many bytes a page is. */
export const PAGE = 4096;

/** The most pages remembered at once: 4 MiB of them. */
const MOST = 1024;

/** What a page holds, up to the zeros it ends in, and the format that it is in. */
export interface Held {
  readonly format: number;
  readonly bytes: Uint8Array;
}

/**
 * The pages of a volume that are being changed, or were and are not written yet:
 * they stand for what the database holds.
 */
export interface Copy {
  /** Whether the changes of it are still being made. */
  stage: "changing" | "changed";
  /** The pages that hold something in the database. */
  readonly before: readonly number[];
  readonly now: Map<number, Held>;
}

/** What each page holds, by volume. */
const read = new Map<string, Map<number, Held>>();
let count = 0;

/** The copies, by volume. */
export const copies = new Map<string, Copy>();

/** What page `page` of the volume `volume` is known to hold. */
export function known(volume: string, page: number): Held | undefined {
  return read.get(volume)?.get(page);
}

/** Remembers what page `page` of the volume `volume` holds. */
export function remember(volume: string, page: number, held: Held): void {
  if (count >= MOST) {
    forgetRead();
  }
  let of = read.get(volume);
  if (of === undefined) {
    of = new Map();
    read.set(volume, of);
  }
  const before = of.size;
  of.set(page, held);
  count += of.size - before;
}

/** Forgets every page that was read. */
export function forgetRead(): void {
  read.clear();
  count = 0;
}

/** Forgets every page, as for another call. */
export function forget(): void {
  forgetRead();
  copies.clear();
}

/** `page` without the zeros it ends in. */
export function trimmed(page: Uint8Array): Uint8Array {
  let length = page.length;
  if (length > 0 && page[length - 1] !== 0) {
    return page;
  }
  // Four bytes at a time where all are zeros: the engine interprets this.
  const words = page.byteOffset % 4 === 0 ? new Uint32Array(page.buffer, page.byteOffset, length >> 2) : undefined;
  while (length > 0 && page[length - 1] === 0) {
    length -= length % 4 === 0 && words?.[length / 4 - 1] === 0 ? 4 : 1;
  }
  return length === page.length ? page : page.subarray(0, length);
}
