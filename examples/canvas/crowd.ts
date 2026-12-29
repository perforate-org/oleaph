// The crowd: programs that paint together as people would, each waiting for
// its stroke to be confirmed before the next, and signing with a key of its own.

import { Agent, request } from "node:http";

import { SessionKey, Signer } from "@oleaph/signer";

import type { Audit } from "./audit.ts";
import { CELLS, SCENES, SIDE } from "./scenes.ts";

/** A cell that was painted, as the app tells it: the painter by their number. */
export interface Stroke {
  cell: number;
  color: string;
  count: number;
  painter: number;
}

/** How long a person's stroke stays. */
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
  /** Who each painter is. */
  readonly #signers: Promise<Signer>[] = [];
  #scene = 0;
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
        await new Promise((resolve) => setTimeout(resolve, 5));
        continue;
      }
      at = cell;
      const color = SCENES[this.#scene]?.[cell] ?? 0;
      this.#asked.add(cell);
      const began = performance.now();
      const signer = await (this.#signers[painter] ??= SessionKey.generate().then(Signer.of));
      const stroke = await this.#ask(signer, { cell, color });
      // What is told of a stroke may come after the answer to it.
      setTimeout(() => this.#asked.delete(cell), 1_000);
      if (typeof stroke === "string") {
        this.#audit.unanswered(stroke);
        await new Promise((resolve) => setTimeout(resolve, 100));
      } else {
        this.#held[cell] = color;
        this.#audit.confirmed(stroke, { color, painter: signer.principal }, performance.now() - began);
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
    // The next scene begins at once: a crowd that rests looks like nodes that stand still.
    this.#scene = (this.#scene + 1) % SCENES.length;
    return undefined;
  }

  #wants(cell: number): boolean {
    if (cell < 0 || cell >= CELLS || this.#asked.has(cell)) return false;
    return this.#held[cell] !== SCENES[this.#scene]?.[cell] && (this.#kept[cell] ?? 0) < performance.now();
  }

  /** The stroke the app confirms, or why it does not. */
  async #ask(signer: Signer, stroke: { cell: number; color: number }): Promise<Stroke | string> {
    const body = JSON.stringify(stroke);
    const signed = await signer.request(this.#app, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body,
    });
    const headers = Object.fromEntries(signed.headers);
    return new Promise((resolve) => {
      const asking = request(this.#app, { method: "POST", agent: this.#agent, headers }, (answer) => {
        const parts: Buffer[] = [];
        answer.on("data", (part: Buffer) => parts.push(part));
        answer.on("error", (error) => resolve(error.message));
        answer.on("end", () => {
          const told = Buffer.concat(parts).toString();
          resolve(answer.statusCode === 200 ? JSON.parse(told) : `${answer.statusCode} ${told}`);
        });
      });
      asking.on("error", (error) => resolve(error.message));
      asking.end(body);
    });
  }
}
