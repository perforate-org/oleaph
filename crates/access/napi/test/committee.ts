/** Four real nodes, each of its own operator, that keep the space `ledger` together. */

import { type ChildProcess, spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { platform } from "node:process";
import { createInterface } from "node:readline";

import { publicKey } from "../ts/index.ts";
import { keyOf, OLEAPH, port } from "./node.ts";

const OPERATORS = ["alice", "bob", "carol", "dave"];

/** One of them, and where it answers HTTP. */
type Member = { readonly process: ChildProcess; readonly origin: string };

export class Committee implements AsyncDisposable {
  readonly #dir: string;
  readonly #members: readonly Member[];
  /** The text of its charter. */
  readonly charter: string;
  /** The secret of the client that they let in. */
  readonly key: string;

  private constructor(dir: string, members: readonly Member[], charter: string) {
    this.#dir = dir;
    this.#members = members;
    this.charter = charter;
    this.key = keyOf(join(dir, "client"), "--secret");
  }

  static async start(): Promise<Committee> {
    const dir = mkdtempSync(join(tmpdir(), "oleaph-committee-"));
    const client = publicKey({ keyDir: join(dir, "client") });
    const places = await Promise.all(
      OPERATORS.map(async (operator, index) => {
        const home = join(dir, operator);
        return { id: `${index + 1}`, operator, home, listen: `127.0.0.1:${await port()}` };
      }),
    );
    const members = places.map(({ id, operator, home, listen }) =>
      `member ${id} ${listen} ${keyOf(home)} ${keyOf(home, "--vote", "40")} ${operator}\n`
    );
    const charter = `shard 40\nspace 7 ledger\n${members.join("")}`;
    const file = join(dir, "charter");
    writeFileSync(file, charter);
    const started = places.map(async ({ id, home, listen }): Promise<Member> => {
      const args = ["run", "--id", id, "--dir", home, "--listen", listen, "--client", client];
      args.push("--bft", file, "--http", "127.0.0.1:0", ...(id === "1" ? ["--found"] : []));
      const process = spawn(OLEAPH, args, { stdio: ["pipe", "pipe", "inherit"] });
      // The last thing that it says of itself before it is asked.
      for await (const line of createInterface({ input: process.stdout })) {
        const [, origin] = /^calling apps over HTTP at (\S+)/.exec(line) ?? [];
        if (origin !== undefined) {
          process.stdout.resume();
          return { process, origin };
        }
      }
      throw new Error(`node ${id} ended`);
    });
    return new Committee(dir, await Promise.all(started), charter);
  }

  /** Where the member `id`, from 1 on, answers HTTP. */
  origin(id: number): string {
    return this.#member(id).origin;
  }

  /** Has the member `id` answer nobody any more. */
  silence(id: number): void {
    // Windows stops nobody for a while.
    this.#member(id).process.kill(platform === "win32" ? "SIGKILL" : "SIGSTOP");
  }

  #member(id: number): Member {
    const member = this.#members[id - 1];
    if (member === undefined) {
      throw new Error(`there is no member ${id}`);
    }
    return member;
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await Promise.all(this.#members.map(({ process }) => {
      const ended = new Promise((resolve) => process.once("exit", resolve));
      process.kill("SIGKILL");
      return ended;
    }));
    rmSync(this.#dir, { recursive: true });
  }
}
