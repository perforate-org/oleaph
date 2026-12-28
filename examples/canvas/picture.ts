// The picture as a node answers for it.

import { CELLS } from "./scenes.ts";

const COLORS = 16;
/** The bytes of a color, `#rrggbb`, and of a cell: its color, how often it was painted, and by whom. */
const COLOR = 7;
const CELL = 8;

/** A picture that was read: its colors, its painters, and what each cell holds. */
export class Picture {
  readonly palette: readonly string[];
  /** The principals of the painters, by their numbers less one. */
  readonly #painters: readonly string[];
  readonly #cells: DataView;

  private constructor(whole: ArrayBuffer, painters: readonly string[]) {
    this.#painters = painters;
    const names = new TextDecoder().decode(new Uint8Array(whole, 0, COLORS * COLOR));
    this.palette = Array.from({ length: COLORS }, (_, at) => names.slice(at * COLOR, (at + 1) * COLOR));
    this.#cells = new DataView(whole, COLORS * COLOR);
  }

  /** Reads that of the app at `app`. */
  static async read(app: string): Promise<Picture> {
    const answer = await fetch(new URL("picture", app), { signal: AbortSignal.timeout(5_000) });
    if (!answer.ok) throw new Error(`the picture is not to be read: ${answer.status}`);
    const whole = await answer.arrayBuffer();
    // Whoever painted what it holds had a number by then.
    return new Picture(whole, await painters(app));
  }

  /** How often a cell was painted, its color, and the principal of who painted it, if anybody did. */
  cell(cell: number): { count: number; color: number; painter: string | undefined } {
    const held = this.#cells.getUint32(cell * CELL, true);
    const painter = this.#painters[this.#cells.getUint32(cell * CELL + 4, true) - 1];
    return { count: held >>> 8, color: held & 0xff, painter };
  }
}

/** The principals of all who painted, in the order of their numbers. */
async function painters(app: string): Promise<string[]> {
  const named: string[] = [];
  for (;;) {
    const url = new URL(`painters?after=${named.length}`, app);
    const answer = await fetch(url, { signal: AbortSignal.timeout(5_000) });
    if (!answer.ok) throw new Error(`the painters are not to be read: ${answer.status}`);
    const more = (await answer.json()) as string[];
    if (more.length === 0) return named;
    named.push(...more);
  }
}
