// Checks the picture against what was promised. A stroke that was confirmed
// must stay in the picture until the cell is painted anew, and each node is to
// tell of it in the color it was asked for.

import type { Stroke } from "./crowd.ts";
import { CELLS } from "./scenes.ts";

const COLORS = 16;
/** The bytes of a color, `#rrggbb`, and of a cell. */
const COLOR = 7;
const CELL = 4;

/** What the room shows of it. */
export interface Findings {
  confirmed: number;
  lost: number;
  unanswered: number;
  /** Strokes confirmed in the last second, and how long they took, in milliseconds. */
  rate: number;
  median: number;
  slowest: number;
  /** How many strokes each node told of in another color than was asked for. */
  lies: Record<number, number>;
}

export class Audit {
  readonly #picture: URL;
  #palette: string[] = [];
  /** The last stroke that was promised of each cell: how manyth it is, and its color. */
  readonly #counts = new Uint32Array(CELLS);
  readonly #colors = new Int8Array(CELLS).fill(-1);
  /** The colors asked for in the strokes a node may still tell of. */
  readonly #asked = new Map<string, { color: number; at: number }>();
  /** What nodes told of strokes whose confirmation did not come yet. */
  readonly #early = new Map<string, { node: number; color: string }[]>();
  #recent: { at: number; took: number }[] = [];
  #confirmed = 0;
  #unanswered = 0;
  readonly #lost = new Set<string>();
  readonly #lies: Record<number, number> = {};

  constructor(app: string) {
    this.#picture = new URL("picture", app);
  }

  confirmed({ cell, count }: Stroke, color: number, took: number): void {
    this.#confirmed += 1;
    this.#recent.push({ at: performance.now(), took });
    if (count > (this.#counts[cell] ?? 0)) {
      this.#counts[cell] = count;
      this.#colors[cell] = color;
    }
    const stroke = `${cell} ${count}`;
    this.#asked.set(stroke, { color, at: performance.now() });
    for (const { node, color: told } of this.#early.get(stroke) ?? []) this.#judge(node, told, color);
    this.#early.delete(stroke);
  }

  /** Notes that a stroke was not confirmed: whether it is in the picture is not known. */
  unanswered(): void {
    this.#unanswered += 1;
  }

  /** Checks what `node` tells of a stroke against what was asked for. */
  told(node: number, { cell, color, count }: Stroke): void {
    const stroke = `${cell} ${count}`;
    const asked = this.#asked.get(stroke);
    if (asked !== undefined) this.#judge(node, color, asked.color);
    else this.#early.set(stroke, [...(this.#early.get(stroke) ?? []), { node, color }]);
  }

  /** Reads the whole picture, and looks for each stroke that was promised. */
  async check(): Promise<void> {
    // Those promised before it is read are in it.
    const [counts, colors] = [this.#counts.slice(), this.#colors.slice()];
    const answer = await fetch(this.#picture, { signal: AbortSignal.timeout(5_000) });
    if (!answer.ok) throw new Error(`the picture is not to be read: ${answer.status}`);
    const whole = await answer.arrayBuffer();
    const names = new TextDecoder().decode(new Uint8Array(whole, 0, COLORS * COLOR));
    this.#palette = Array.from({ length: COLORS }, (_, at) => names.slice(at * COLOR, (at + 1) * COLOR));
    const cells = new DataView(whole, COLORS * COLOR);
    for (const [cell, count] of counts.entries()) {
      const held = cells.getUint32(cell * CELL, true);
      const kept = held >>> 8 > count || (held >>> 8 === count && (count === 0 || (held & 0xff) === colors[cell]));
      if (!kept) this.#lost.add(`${cell} ${count}`);
    }
    this.#forget();
  }

  findings(): Findings {
    const since = performance.now() - 1_000;
    this.#recent = this.#recent.filter(({ at }) => at > since);
    const times = this.#recent.map(({ took }) => took).sort((one, other) => one - other);
    const at = (share: number) => times[Math.floor(times.length * share)] ?? 0;
    return {
      confirmed: this.#confirmed,
      lost: this.#lost.size,
      unanswered: this.#unanswered,
      rate: times.length,
      median: at(0.5),
      slowest: at(0.99),
      lies: { ...this.#lies },
    };
  }

  #judge(node: number, told: string, asked: number): void {
    const wanted = this.#palette[asked];
    if (wanted !== undefined && told !== wanted) this.#lies[node] = (this.#lies[node] ?? 0) + 1;
  }

  /** Forgets the strokes that no node tells of any more. */
  #forget(): void {
    const old = performance.now() - 20_000;
    for (const [stroke, { at }] of this.#asked) {
      if (at > old) break;
      this.#asked.delete(stroke);
    }
    // Those a person painted are never asked for here.
    for (const stroke of this.#early.keys()) {
      if (this.#early.size <= 20_000) break;
      this.#early.delete(stroke);
    }
  }
}
