/** Answers that come bit by bit: the other side of `remote/src/lib.rs`'s `flowing`. */

import { Reader, Writer } from "@oleaph/data/wire";

import { pause } from "../again.ts";
import type * as binding from "../binding.ts";
import { OleaphError } from "../error.ts";
import { type Asked, type Door, failed, opened } from "./door.ts";
import type { Graph, Space } from "./space.ts";

/**
 * How long nothing may come, in milliseconds, before the connection counts as
 * lost: a node says every ten seconds that it is there.
 */
const SILENT = 35_000;

/** The pauses before a question is asked again, in milliseconds, doubled up to the most. */
const FIRST_PAUSE = 100;
const MOST_PAUSE = 5_000;

/** The tags of questions. */
const VALUES = 0;
const ENTRIES = 1;
const GRAPH = 2;

/** The frames of one response. */
class Frames {
  readonly #body: ReadableStreamDefaultReader<Uint8Array>;
  readonly #stop: AbortController;
  /** What came of the next frames. */
  #came: Uint8Array = new Uint8Array();

  constructor(body: ReadableStream<Uint8Array>, stop: AbortController) {
    this.#body = body.getReader();
    this.#stop = stop;
  }

  /** What a node answers `asked` with, until `stop` aborts. */
  static async of(door: Door, asked: Asked, stop: AbortController): Promise<Frames> {
    const response = await door.post(asked, stop.signal);
    if (response.status !== 200 || response.body === null) {
      if (response.headers.get("content-type") === "application/x-oleaph") {
        opened(new Uint8Array(await response.arrayBuffer()));
      }
      await response.body?.cancel();
      throw new OleaphError("unavailable", `the server answered ${response.status}`);
    }
    return new Frames(response.body, stop);
  }

  /** The next frame. */
  async next(): Promise<Uint8Array> {
    while (true) {
      const length = await this.#take(4);
      const frame = await this.#take(new Reader(length).unsigned());
      if (frame.length > 0) {
        return frame;
      }
    }
  }

  /** The next `length` bytes, which are nobody else's. */
  async #take(length: number): Promise<Uint8Array> {
    const parts = [this.#came];
    let held = this.#came.length;
    while (held < length) {
      const part = await this.#more();
      parts.push(part);
      held += part.length;
    }
    const whole = new Uint8Array(held);
    parts.reduce((at, part) => (whole.set(part, at), at + part.length), 0);
    this.#came = whole.subarray(length);
    return whole.slice(0, length);
  }

  async #more(): Promise<Uint8Array> {
    const silent = setTimeout(() => this.#stop.abort(), SILENT);
    try {
      const { value } = await this.#body.read();
      if (value === undefined) {
        throw new OleaphError("unavailable", "the connection ended before the answer did");
      }
      return value;
    } finally {
      clearTimeout(silent);
    }
  }
}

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
      const frames = await (this.#frames ??= Frames.of(this.#door, this.#asked, this.#stop));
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
      this.#frames = await Frames.of(this.#door, asked, this.#stop);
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
