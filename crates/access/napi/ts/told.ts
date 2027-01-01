/** Answers as rows, of which only those come that are others: the other side of `driver/src/link/told.rs`. */

import { Answer } from "./frame.ts";

/** What says whether rows follow, or where they were. */
const SAME = 0;

/** Bytes as text of as many characters, by which a map finds them. */
const ONE_EACH = new TextDecoder("latin1");

export const asText = (bytes: Uint8Array): string => ONE_EACH.decode(bytes);

/** A row of an answer. It is the same object in every answer that has it. */
export type Line<R> = { readonly row: R; readonly text: string };

/** How the rows of an answer are read. */
export type Layout<R> = {
  /** What its columns are called, if it has any. */
  readonly names: readonly string[];
  readonly row: (read: Answer) => R;
};

/** An answer as it was told last. */
export class Told<R> {
  readonly layout: Layout<R>;
  readonly lines: ReadonlyArray<Line<R>>;
  readonly #head: string;

  private constructor(layout: Layout<R>, head: string, lines: ReadonlyArray<Line<R>>) {
    this.layout = layout;
    this.#head = head;
    this.lines = lines;
  }

  /**
   * The answer that `read` tells to whoever was told `last`, or that itself if
   * it is no other.
   */
  static next<R>(read: Answer, layout: (head: Answer) => Layout<R>, last?: Told<R>): Told<R> {
    const columns = read.bytes();
    const head = asText(columns);
    const before = last !== undefined && last.#head === head ? last : undefined;
    const of = before?.layout ?? layout(new Answer(columns));
    const had = before?.lines ?? [];
    const lines: Array<Line<R>> = [];
    let others = 0;
    while (read.more) {
      if (read.byte() === SAME) {
        const from = read.unsigned();
        // More may come than a call takes arguments.
        had.slice(from, from + read.unsigned()).forEach((line) => lines.push(line));
      } else {
        for (let left = read.unsigned(); left > 0; left -= 1, others += 1) {
          const { value: row, bytes } = read.spanned(() => of.row(read));
          lines.push({ row, text: asText(bytes) });
        }
      }
    }
    // None is said to be as before when another node goes on, which does not
    // know what the one before it told.
    const known = others === lines.length ? recognised(lines, had) : lines;
    const isSame =
      before !== undefined &&
      known.length === had.length &&
      known.every((line, place) => line === had[place]);
    return isSame ? before : new Told(of, head, known);
  }
}

/** `lines`, those of them that are among `had` as they are there. */
function recognised<R>(
  lines: ReadonlyArray<Line<R>>,
  had: ReadonlyArray<Line<R>>,
): ReadonlyArray<Line<R>> {
  const known = new Named(had, ({ text }) => text);
  return lines.map((line) => known.take(line.text) ?? line);
}

/** Lines by names, of which several may have the same. */
class Named<R> {
  readonly #lines = new Map<string, Array<Line<R>>>();

  constructor(lines: Iterable<Line<R>>, name: (line: Line<R>) => string) {
    for (const line of lines) {
      const named = this.#lines.get(name(line));
      if (named === undefined) this.#lines.set(name(line), [line]);
      else named.push(line);
    }
  }

  /** The first that goes by `name` and was not taken, if there is one. */
  take(name: string): Line<R> | undefined {
    return this.#lines.get(name)?.shift();
  }
}

/**
 * What became of a row, or of an entry of a map, `[key, value]`: it was `added`
 * to the answer, `removed` from it, or `modified`, when it was `before`.
 */
export type Change<T> =
  | { readonly type: "added" | "removed"; readonly row: T }
  | { readonly type: "modified"; readonly row: T; readonly before: T };

/**
 * What became of the rows `before` in those of `after`: first those removed,
 * then the others in their order. Rows of the same `key` are one that was
 * modified, if there is one: of several, the first is the first.
 */
export function changes<R>(
  before: Iterable<Line<R>>,
  after: ReadonlyArray<Line<R>>,
  key?: (row: R) => string,
): Array<Change<Line<R>>> {
  const gone = new Set(before);
  const come = after.filter((line) => !gone.delete(line));
  const were = key && new Named(gone, ({ row }) => key(row));
  const others = come.map((row): Change<Line<R>> => {
    const was = key && were?.take(key(row.row));
    if (was === undefined) return { type: "added", row };
    gone.delete(was);
    return { type: "modified", row, before: was };
  });
  return [...Array.from(gone, (row) => ({ type: "removed", row }) as const), ...others];
}
