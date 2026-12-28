/**
 * The pages of volumes that a call has read or written, so that it asks the
 * database for none twice: `area/pages.rs` of the Rust SDK says why that is
 * sound. An instance of an app serves one call.
 */

/** How many bytes a page is. */
export const PAGE = 4096;

/** The most pages remembered at once: 4 MiB of them. */
const MOST = 1024;

/** What each page holds, up to the zeros it ends in, by volume. */
const read = new Map<string, Map<number, Uint8Array>>();
let count = 0;

/** What page `page` of the volume `volume` is known to hold. */
export function known(volume: string, page: number): Uint8Array | undefined {
  return read.get(volume)?.get(page);
}

/** Remembers what each of `pages` of the volume `volume` holds. */
export function remember(volume: string, pages: Iterable<readonly [number, Uint8Array]>): void {
  for (const [page, held] of pages) {
    if (count >= MOST) {
      forget();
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
}

/** Forgets every page. */
export function forget(): void {
  read.clear();
  count = 0;
}

/** `page`, which begins at the start of its buffer, without the zeros it ends in. */
export function trimmed(page: Uint8Array): Uint8Array {
  let length = page.length;
  // Four bytes at a time where all are zeros: the engine interprets this.
  const words = new Uint32Array(page.buffer, 0, length >> 2);
  while (length > 0 && page[length - 1] === 0) {
    length -= length % 4 === 0 && words[length / 4 - 1] === 0 ? 4 : 1;
  }
  return length === page.length ? page : page.subarray(0, length);
}
