// The crowd: programs that paint together as people would, each waiting for
// its stroke to be confirmed before the next.

import { Agent, request } from "node:http";

import type { Audit } from "./audit.ts";
import { CELLS, SCENES, SIDE } from "./scenes.ts";

/** A cell that was painted, as the app tells it. */
export interface Stroke {
  cell: number;
  color: string;
  count: number;
}

/** How long a scene that is painted stays, and how long a person's stroke does. */
const PAUSE = 4_000;
const PERSONAL = 30_000;
/** The steps to the cells around one. */
const NEAR = [-SIDE - 1, -SIDE, -SIDE + 1, 1, SIDE + 1, SIDE, SIDE - 1, -1];

export class Crowd {
  readonly #app: URL;
  readonly #audit: Audit;
  readonly #agent = new Agent({ keepAlive: true });
  /** What each cell holds, as far as the crowd knows, and until when a person's stays. */
  readonly #held = new Int8Array(CELLS).fill(-1);
  readonly #kept = new Float64Array(CELLS);
  readonly #asked = new Set<number>();
  #scene = 0;
  #left = CELLS;
  #painters = 0;
  #size = 0;

  constructor(app: string, audit: Audit) {
    this.#app = new URL("strokes", app);
    this.#audit = audit;
  }

  get size(): number {
    return this.#size;
  }

  /** Has so many paint from now on. */
  resize(size: number): void {
    this.#size = size;
    while (this.#painters < size) void this.#paint(this.#painters++);
  }

  /** Notes a stroke that the watcher told of: one the crowd did not ask for is a person's. */
  heard({ cell }: Stroke): void {
    if (this.#asked.has(cell)) return;
    this.#kept[cell] = performance.now() + PERSONAL;
    this.#held[cell] = -1;
  }

  /** One painter: it goes on beside where it was, or elsewhere once that is done. */
  async #paint(painter: number): Promise<void> {
    let at = Math.floor(Math.random() * CELLS);
    while (painter < this.#size) {
      const cell = this.#next(at);
      if (cell === undefined) {
        await new Promise((resolve) => setTimeout(resolve, 100));
        continue;
      }
      at = cell;
      const color = SCENES[this.#scene]?.[cell] ?? 0;
      this.#asked.add(cell);
      const began = performance.now();
      const stroke = await this.#ask({ cell, color });
      // What is told of a stroke may come after the answer to it.
      setTimeout(() => this.#asked.delete(cell), 1_000);
      if (stroke === undefined) {
        this.#audit.unanswered();
        await new Promise((resolve) => setTimeout(resolve, 100));
      } else {
        this.#held[cell] = color;
        this.#audit.confirmed(stroke, color, performance.now() - began);
      }
    }
    this.#painters -= 1;
  }

  /** A cell near `at` that the scene wants painted, or any. */
  #next(at: number): number | undefined {
    const scene = SCENES[this.#scene];
    const turn = Math.floor(Math.random() * NEAR.length);
    const near = NEAR.map((_, step) => at + (NEAR[(turn + step) % NEAR.length] ?? 0)).filter((cell) => this.#wants(cell));
    const beside = near.find((cell) => scene?.[cell] === scene?.[at]) ?? near[0];
    if (beside !== undefined) return beside;
    const from = Math.floor(Math.random() * CELLS);
    for (let step = 0; step < CELLS; step += 1) {
      const cell = (from + step) % CELLS;
      if (this.#wants(cell)) return cell;
    }
    if (this.#left !== 0) {
      this.#left = 0;
      setTimeout(() => {
        this.#scene = (this.#scene + 1) % SCENES.length;
        this.#left = CELLS;
      }, PAUSE);
    }
    return undefined;
  }

  #wants(cell: number): boolean {
    if (cell < 0 || cell >= CELLS || this.#asked.has(cell)) return false;
    return this.#held[cell] !== SCENES[this.#scene]?.[cell] && (this.#kept[cell] ?? 0) < performance.now();
  }

  /** The stroke the app confirms, unless it does not. */
  #ask(stroke: { cell: number; color: number }): Promise<Stroke | undefined> {
    return new Promise((resolve) => {
      const headers = { "content-type": "application/json" };
      const asking = request(this.#app, { method: "POST", agent: this.#agent, headers }, (answer) => {
        const parts: Buffer[] = [];
        answer.on("data", (part: Buffer) => parts.push(part));
        answer.on("error", () => resolve(undefined));
        answer.on("end", () =>
          resolve(answer.statusCode === 200 ? JSON.parse(Buffer.concat(parts).toString()) : undefined),
        );
      });
      asking.on("error", () => resolve(undefined));
      asking.end(JSON.stringify(stroke));
    });
  }
}
