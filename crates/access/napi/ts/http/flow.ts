/** Answers that come bit by bit: the other side of `driver/src/acts.rs`'s `Flow`. */

import { Reader, Writer } from "@oleaph/data/wire";

import { pause } from "../again.ts";
import type * as binding from "../binding.ts";
import { OleaphError } from "../error.ts";
import { type Asked, type Door, failed, type Frames, opened } from "./door.ts";
import type { Graph, Space } from "./space.ts";

/** The pauses before a question is asked again, in milliseconds, doubled up to the most. */
const FIRST_PAUSE = 100;
const MOST_PAUSE = 5_000;

/** The tags of questions. */
const VALUES = 0;
const ENTRIES = 1;
const GRAPH = 2;

/** The pages of an answer. */
export class Rows implements binding.Rows {
  readonly #door: Door;
  readonly #asked: Asked;
  readonly #stop = new AbortController();
  #frames: Promise<Frames> | undefined;

  constructor(door: Door, asked: Asked) {
    this.#door = door;
    this.#asked = asked;
  }

  next(id: number): void {
    this.#door.settle(id, async (signal) => {
      signal?.addEventListener("abort", () => this.close(), { once: true });
      const frames = await (this.#frames ??= this.#door.frames(this.#asked, this.#stop));
      return frames.next();
    });
  }

  close(): void {
    this.#stop.abort();
  }
}

/** Questions that are followed, over one request after another. */
export class Live implements binding.Live {
  readonly #door: Door;
  readonly #space: string;
  readonly #questions = new Writer();
  /** What each question was answered last. */
  readonly #told: Uint8Array[] = [];
  #stop = new AbortController();
  #frames: Frames | undefined;
  #closed = false;

  constructor(door: Door, space: string) {
    this.#door = door;
    this.#space = space;
  }

  getMany(space: Space, keys: Uint8Array): void {
    this.#ask(space.name, "", VALUES, keys);
  }

  range(space: Space, asked: Uint8Array): void {
    this.#ask(space.name, "", ENTRIES, asked);
  }

  query(graph: Graph, asked: Uint8Array): void {
    this.#ask(graph.space, graph.user ?? "", GRAPH, asked);
  }

  #ask(space: string, user: string, of: number, asked: Uint8Array): void {
    this.#questions.text(space).text(user).byte(of).bytes(asked);
  }

  next(id: number): void {
    this.#door.settle(id, async (signal) => {
      signal?.addEventListener("abort", () => this.close(), { once: true });
      for (let rest = FIRST_PAUSE; ; rest = Math.min(rest * 2, MOST_PAUSE)) {
        try {
          const changed = await this.#changed();
          if (changed !== undefined) {
            return changed;
          }
          rest = FIRST_PAUSE;
        } catch (error) {
          this.#frames = undefined;
          this.#stop.abort();
          const lost = !(error instanceof OleaphError) || error.code === "unavailable";
          if (this.#closed || !lost) {
            throw failed(error);
          }
          await pause(rest);
        }
      }
    });
  }

  /**
   * The next answers that are others than were told before, if any of those that
   * come next are: a node that is asked anew tells all of them.
   */
  async #changed(): Promise<Uint8Array | undefined> {
    if (this.#frames === undefined) {
      this.#stop = new AbortController();
      const asked = { space: this.#space, act: "live", body: this.#questions.frame } as const;
      this.#frames = await this.#door.frames(asked, this.#stop);
    }
    const came = opened(await this.#frames.next());
    if (came === undefined) {
      // The node stops: another goes on.
      throw new OleaphError("unavailable", "the node ended the answer");
    }
    const others = new Writer();
    const read = new Reader(came);
    while (read.more) {
      const [place, answer] = [read.unsigned(), read.bytes()];
      if (!same(this.#told[place], answer)) {
        this.#told[place] = answer;
        others.unsigned(place).bytes(answer);
      }
    }
    const { frame } = others;
    // As a node answers a call: its number, that something follows, and that.
    return frame.length === 0 ? undefined : new Writer().unsigned(0).byte(1).bytes(frame).frame;
  }

  close(): void {
    this.#closed = true;
    this.#stop.abort();
  }
}

function same(told: Uint8Array | undefined, answer: Uint8Array): boolean {
  return told?.length === answer.length && told.every((byte, at) => byte === answer[at]);
}
