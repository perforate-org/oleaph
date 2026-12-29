// Checks the picture against what was promised. A stroke that was confirmed
// must stay in the picture, as its painter's, until the cell is painted anew, and each node is to
// tell of it in the color it was asked for.

import type { Stroke } from "./crowd.ts";
import { Picture } from "./picture.ts";
import { CELLS } from "./scenes.ts";

/** What a stroke was asked for as: its color, and the principal of who signed it. */
export interface Asked {
  color: number;
  painter: string;
}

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
  readonly #app: string;
  #palette: readonly string[] = [];
  /** The last stroke that was promised of each cell: how manyth it is, and what was asked. */
  readonly #counts = new Uint32Array(CELLS);
  readonly #promised = new Array<Asked | undefined>(CELLS);
  /** The colors asked for in the strokes a node may still tell of. */
  readonly #asked = new Map<string, { color: number; at: number }>();
  /** What nodes told of strokes whose confirmation did not come yet. */
  readonly #early = new Map<string, { node: number; color: string }[]>();
  #recent: { at: number; took: number }[] = [];
  #longest = 0;
  #confirmed = 0;
  #unanswered = 0;
  /** Why strokes were not confirmed, and how many for each reason, since this was last asked. */
  #reasons = new Map<string, number>();
  readonly #lost = new Set<string>();
  readonly #lies: Record<number, number> = {};

  constructor(app: string) {
    this.#app = app;
  }

  confirmed({ cell, count }: Stroke, asked: Asked, took: number): void {
    this.#confirmed += 1;
    this.#longest = Math.max(this.#longest, took);
    this.#recent.push({ at: performance.now(), took });
    if (count > (this.#counts[cell] ?? 0)) {
      this.#counts[cell] = count;
      this.#promised[cell] = asked;
    }
    const { color } = asked;
    const stroke = `${cell} ${count}`;
    this.#asked.set(stroke, { color, at: performance.now() });
    for (const { node, color: told } of this.#early.get(stroke) ?? []) this.#judge(node, told, color);
    this.#early.delete(stroke);
  }

  /** Notes that a stroke was not confirmed, and why: whether it is in the picture is not known. */
  unanswered(why: string): void {
    this.#unanswered += 1;
    this.#reasons.set(why, (this.#reasons.get(why) ?? 0) + 1);
  }

  /** Why strokes were not confirmed since this was last asked, each with how many. */
  reasons(): string {
    const reasons = [...this.#reasons].map(([why, count]) => `${count} for "${why}"`).join(", ");
    this.#reasons = new Map();
    return reasons;
  }

  /** The longest that a stroke took to be confirmed since this was last asked, in milliseconds. */
  longest(): number {
    const longest = this.#longest;
    this.#longest = 0;
    return longest;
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
    const [counts, promised] = [this.#counts.slice(), this.#promised.slice()];
    const picture = await Picture.read(this.#app);
    this.#palette = picture.palette;
    for (const [cell, count] of counts.entries()) {
      const held = picture.cell(cell);
      const asked = promised[cell];
      const same = held.color === asked?.color && held.painter === asked.painter;
      const kept = held.count > count || (held.count === count && (count === 0 || same));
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
