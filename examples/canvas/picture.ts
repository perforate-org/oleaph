// The picture as a node answers for it.

import { CELLS } from "./scenes.ts";

const COLORS = 16;
/** The bytes of a color, `#rrggbb`, and of a cell. */
const COLOR = 7;
const CELL = 4;

/** A picture that was read: its colors, and what each cell holds. */
export class Picture {
  readonly palette: readonly string[];
  readonly #cells: DataView;

  private constructor(whole: ArrayBuffer) {
    const names = new TextDecoder().decode(new Uint8Array(whole, 0, COLORS * COLOR));
    this.palette = Array.from({ length: COLORS }, (_, at) => names.slice(at * COLOR, (at + 1) * COLOR));
    this.#cells = new DataView(whole, COLORS * COLOR);
  }

  /** Reads that of the app at `app`. */
  static async read(app: string): Promise<Picture> {
    const answer = await fetch(new URL("picture", app), { signal: AbortSignal.timeout(5_000) });
    if (!answer.ok) throw new Error(`the picture is not to be read: ${answer.status}`);
    return new Picture(await answer.arrayBuffer());
  }

  /** How often a cell was painted, and its color. */
  cell(cell: number): { count: number; color: number } {
    const held = this.#cells.getUint32(cell * CELL, true);
    return { count: held >>> 8, color: held & 0xff };
  }

  /** Whether it has every stroke that `other` has. */
  has(other: Picture): boolean {
    for (let cell = 0; cell < CELLS; cell += 1) {
      if (this.cell(cell).count < other.cell(cell).count) return false;
    }
    return true;
  }
}
