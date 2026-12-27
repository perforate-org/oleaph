/** A real server of Oleaph Search, that asks for keys. */

import { type ChildProcess, spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const built = new URL("../../../../../../target/debug/oleaph", import.meta.url).pathname;
/** The `oleaph` binary: `cargo build -p oleaph-node` makes the default. */
const OLEAPH = process.env["OLEAPH_BIN"] ?? built;

export class Server implements AsyncDisposable {
  readonly #dir: string;
  readonly #process: ChildProcess;
  readonly url: string;
  /** The key that may do everything. */
  readonly key: string;

  private constructor(dir: string, process: ChildProcess, url: string) {
    this.#dir = dir;
    this.#process = process;
    this.url = url;
    this.key = readFileSync(join(dir, "key"), "utf8").trim();
  }

  static async start(): Promise<Server> {
    const dir = mkdtempSync(join(tmpdir(), "oleaph-search-"));
    const args = ["search", "--dir", join(dir, "data"), "--listen", "127.0.0.1:0"];
    args.push("--admin-key", join(dir, "key"));
    const server = spawn(OLEAPH, args, { stdio: ["ignore", "pipe", "inherit"] });
    for await (const line of createInterface({ input: server.stdout })) {
      const url = /http:\/\/[\d.:]+/.exec(line)?.[0];
      if (url !== undefined) {
        return new Server(dir, server, url);
      }
    }
    throw new Error("the server ended before it listened");
  }

  async [Symbol.asyncDispose](): Promise<void> {
    const ended = new Promise((resolve) => this.#process.once("exit", resolve));
    this.#process.kill();
    await ended;
    rmSync(this.#dir, { recursive: true });
  }
}
