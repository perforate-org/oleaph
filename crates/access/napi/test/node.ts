/** A real node, run as a test's cluster and driven through its console. */

import { spawn, spawnSync, type ChildProcessWithoutNullStreams } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout } from "node:timers/promises";

import { publicKey } from "../ts/index.ts";

const target = new URL("../../../../target/debug/oleaph", import.meta.url).pathname;

/** The `oleaph` binary: `cargo build -p oleaph-node` makes the default. */
export const OLEAPH = process.env["OLEAPH_BIN"] ?? target;

/** A port nothing listens on, as far as the system knows. */
async function port(): Promise<number> {
  const server = createServer();
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  await new Promise((resolve) => server.close(resolve));
  if (typeof address !== "object" || address === null) {
    throw new Error("no address");
  }
  return address.port;
}

/** What `oleaph key` prints, given `args`. */
function key(...args: string[]): string {
  const { status, stdout, stderr } = spawnSync(OLEAPH, ["key", ...args], { encoding: "utf8" });
  if (status !== 0) {
    throw new Error(`oleaph key: ${stderr}`);
  }
  return stdout.trim();
}

/** The secret key that is kept in `dir`. */
export function secretOf(dir: string): string {
  return key(dir, "--secret");
}

/** A cluster of one node, with the space `ledger` Byzantine fault tolerant. */
export class Node implements AsyncDisposable {
  readonly #dir: string;
  readonly #process: ChildProcessWithoutNullStreams;
  readonly #lines: AsyncIterator<string>;
  /** Where it is, as `connect` takes it. */
  readonly url: string;
  /** The charter of `ledger`. */
  readonly charter: string;
  /** Where the client the node lets in keeps its secret. */
  readonly client: string;

  private constructor(dir: string, listen: string) {
    this.#dir = dir;
    this.client = join(dir, "client");
    this.charter = join(dir, "charter");
    const home = join(dir, "node");
    const transport = key(home);
    this.url = key(home, "--url", listen);
    writeFileSync(
      this.charter,
      `shard 40\nspace 7 ledger\nmember 1 ${listen} ${transport} ${key(home, "--vote", "40")} alice\n`,
    );
    const args = ["run", "--id", "1", "--dir", home, "--listen", listen];
    args.push("--client", publicKey({ keyDir: this.client }), "--bft", this.charter, "--found");
    this.#process = spawn(OLEAPH, args);
    this.#process.stderr.pipe(process.stderr);
    this.#lines = createInterface({ input: this.#process.stdout })[Symbol.asyncIterator]();
  }

  static async start(): Promise<Node> {
    const dir = mkdtempSync(join(tmpdir(), "oleaph-client-"));
    const node = new Node(dir, `127.0.0.1:${await port()}`);
    await node.#hear(`ready at ${node.url} `);
    // Written once its shard elected a leader.
    await node.ask("put started yes", "ok at");
    return node;
  }

  async #hear(expected: string): Promise<void> {
    const { value } = await this.#lines.next();
    if (typeof value !== "string" || !value.startsWith(expected)) {
      throw new Error(`the node said ${value}, not ${expected}`);
    }
  }

  /** Types `line` at the console, whose one line of answer starts so. */
  async ask(line: string, expected: string): Promise<void> {
    this.#process.stdin.write(`${line}\n`);
    await this.#hear(expected);
  }

  /** Asks every 20 ms whether `holds`, for ten seconds at most. */
  async until(holds: () => Promise<boolean>): Promise<void> {
    for (const end = Date.now() + 10_000; !(await holds()); await setTimeout(20)) {
      if (Date.now() > end) {
        throw new Error("it did not come to hold");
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
