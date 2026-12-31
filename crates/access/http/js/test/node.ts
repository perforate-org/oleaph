/** A real node with an app that says who calls it, for the tests of what a page does. */

import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout } from "node:timers/promises";

const built = new URL("../../../../../target/debug/oleaph", import.meta.url).pathname;
/** The `oleaph` binary: `cargo build -p oleaph-node` makes the default. */
const OLEAPH = process.env["OLEAPH_BIN"] ?? built;

const guest = "../../../../procedures/wasm/tests/web-guest.wasm";
const APP = new URL(guest, import.meta.url).pathname;

const CALLING = "calling apps over HTTP at http://127.0.0.1:";

/** A cluster of one node, whose space `default` has the app `web`. */
export class Node implements AsyncDisposable {
  readonly #dir = mkdtempSync(join(tmpdir(), "oleaph-page-"));
  readonly #process: ChildProcessWithoutNullStreams;
  readonly #lines: AsyncIterator<string>;
  /** Where it answers HTTP: passkeys work at `localhost`, not at an address. */
  origin = "";

  private constructor(options: readonly string[]) {
    const args = ["run", "--id", "1", "--dir", this.#dir, "--listen", "127.0.0.1:0", "--found"];
    args.push("--http", "127.0.0.1:0", ...options);
    this.#process = spawn(OLEAPH, args);
    this.#process.stderr.pipe(process.stderr);
    this.#lines = createInterface({ input: this.#process.stdout })[Symbol.asyncIterator]();
  }

  /** Starts one with `options` besides. */
  static async start(...options: readonly string[]): Promise<Node> {
    const node = new Node(options);
    const calling = await node.#hear(CALLING);
    node.origin = `http://localhost:${calling.slice(CALLING.length)}`;
    await node.say(`install default web ${APP}`, "ok: default's shards install it");
    const end = Date.now() + 10_000;
    while (!(await fetch(`${node.origin}/default/web/`)).ok) {
      if (Date.now() > end) {
        throw new Error("the app does not answer");
      }
      await setTimeout(20);
    }
    return node;
  }

  /** Says `line` to its console, which answers with what starts with `expected`. */
  async say(line: string, expected: string): Promise<string> {
    this.#process.stdin.write(`${line}\n`);
    return this.#hear(expected);
  }

  /** The next line the console says that starts with `expected`. */
  async #hear(expected: string): Promise<string> {
    for (;;) {
      const { value, done } = await this.#lines.next();
      if (done === true || value.startsWith("error")) {
        throw new Error(`the node said ${value}, not ${expected}`);
      }
      if (value.startsWith(expected)) {
        return value;
      }
    }
  }

  async [Symbol.asyncDispose](): Promise<void> {
    const ended = new Promise((resolve) => this.#process.once("exit", resolve));
    this.#process.stdin.end("quit\n");
    await ended;
    rmSync(this.#dir, { recursive: true });
  }
}
