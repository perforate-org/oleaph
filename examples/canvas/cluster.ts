// A committee of four nodes on this machine, a fifth that watches it for the
// page, and what one can do to a member: stop it, have it lie, bring it back.

import { type ChildProcess, execFile, execFileSync, spawn } from "node:child_process";
import { mkdirSync, openSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { promisify } from "node:util";

import { blake3 } from "@noble/hashes/blake3.js";


const run = promisify(execFile);

/** The shard and the space that keep the picture. */
const SHARD = 40;
const SPACE = "wall";
const APP = "canvas";

/** What a node does. One that returns catches up with the others. */
export type Conduct = "honest" | "lying" | "returning" | "stopped";

/** For how long a node that returns must keep up before it counts as back, in milliseconds. */
const KEEPS_UP = 5_000;

/** One `oleaph run` process and its files. */
export class Node {
  readonly id: number;
  readonly dir: string;
  conduct: Conduct = "stopped";
  #process: ChildProcess | undefined;

  constructor(id: number, dir: string) {
    this.id = id;
    this.dir = dir;
    mkdirSync(dir, { recursive: true });
  }

  /** Where the other nodes reach it. */
  get address(): string {
    return `127.0.0.1:${7100 + this.id}`;
  }

  /** Where it tells how it does. */
  get metrics(): string {
    return `http://127.0.0.1:${9100 + this.id}/metrics`;
  }

  /** Where its app answers. */
  get app(): string {
    return `http://127.0.0.1:${8100 + this.id}/${SPACE}/${APP}/`;
  }

  start(binary: string, args: string[]): void {
    const log = openSync(join(this.dir, "log"), "a");
    this.#process = spawn(binary, ["run", "--id", String(this.id), "--dir", this.dir, ...args], {
      stdio: ["pipe", log, log],
    });
  }

  /** Types `line` into its console. */
  tell(line: string): void {
    this.#process?.stdin?.write(`${line}\n`);
  }

  /** Ends the process as `kill -9` does: it finishes nothing. */
  async kill(): Promise<void> {
    const process = this.#process;
    this.#process = undefined;
    this.conduct = "stopped";
    if (process === undefined || process.exitCode !== null || process.signalCode !== null) return;
    const ended = new Promise((resolve) => process.once("exit", resolve));
    process.kill("SIGKILL");
    await ended;
  }
}

export class Cluster {
  readonly members: Node[];
  /** The viewer's own node: it is no member, and believes no single one. */
  readonly watcher: Node;
  readonly #binary: string;
  readonly #dir: string;

  constructor(binary: string, dir: string) {
    this.#binary = binary;
    this.#dir = dir;
    const node = (id: number) => new Node(id, join(dir, `node${id}`));
    this.members = [1, 2, 3, 4].map(node);
    this.watcher = node(5);
  }

  /** Founds the committee and has it install the app. */
  async found(app: string): Promise<void> {
    const client = join(this.#dir, "client");
    const members = this.members.map((node) => {
      const keys = `${this.#key(node.dir)} ${this.#key(node.dir, "--vote", String(SHARD))}`;
      return `member ${node.id} ${node.address} ${keys} operator${node.id}\n`;
    });
    writeFileSync(
      this.#charter,
      `shard ${SHARD}\nspace 7 ${SPACE}\n${members.join("")}controller ${this.#key(client, "--caller")}\n`,
    );
    for (const node of [...this.members, this.watcher]) {
      this.#start(node, node.id === 1 ? ["--found"] : []);
    }
    const install = ["--charter", this.#charter, "--space", SPACE, "install", APP, app];
    await until(async () => run(this.#binary, ["apps", "--dir", client, ...install]), 120);
    for (const node of [...this.members, this.watcher]) {
      await until(async () => (await fetch(new URL("picture", node.app))).ok || Promise.reject(new Error("not yet")), 60);
    }
  }

  /** Brings a member back, with the program that the committee installed. */
  async restore(node: Node): Promise<void> {
    await node.kill();
    corrupt(node, LIES, PALETTE);
    this.#start(node, []);
    node.conduct = "returning";
  }

  /**
   * Waits until a member that started again keeps up with the others: until
   * then the committee is one short, and another that stops is one too many.
   */
  async returned(node: Node): Promise<void> {
    const { conduct } = node;
    let since = performance.now();
    while (node.conduct === conduct && performance.now() - since < KEEPS_UP) {
      await new Promise((resolve) => setTimeout(resolve, 200));
      const keepsUp = await this.#keepsUp(node).catch(() => false);
      if (!keepsUp) since = performance.now();
    }
    if (node.conduct === "returning") node.conduct = "honest";
  }

  /** Whether `node` says that it is abreast of the others. */
  async #keepsUp(node: Node): Promise<boolean> {
    const page = await (await fetch(node.metrics)).text();
    return page.includes(`oleaph_committee_member_behind{shard="${SHARD}"} 0\n`);
  }

  /** Has a member lie: its operator changes the program on its disk. */
  async bribe(node: Node): Promise<void> {
    await node.kill();
    corrupt(node, PALETTE, LIES);
    this.#start(node, []);
    node.conduct = "lying";
  }

  async close(): Promise<void> {
    await Promise.all([...this.members, this.watcher].map((node) => node.kill()));
  }

  get #charter(): string {
    return join(this.#dir, "charter");
  }

  #key(dir: string, ...which: string[]): string {
    return execFileSync(this.#binary, ["key", dir, ...which], { encoding: "utf8" }).trim();
  }

  #start(node: Node, extra: string[]): void {
    const others = [...this.members, this.watcher].filter((other) => other !== node);
    const peers = others.flatMap((other) => ["--peer", `${other.id}=${other.address},${this.#key(other.dir)}`]);
    node.start(this.#binary, [
      ...["--listen", node.address, "--http", new URL(node.app).host, "--metrics", new URL(node.metrics).host],
      ...["--client", this.#key(join(this.#dir, "client"))],
      ...[node === this.watcher ? "--charter" : "--bft", this.#charter],
      ...peers,
      ...extra,
    ]);
    node.conduct = "honest";
  }
}

/** The palette of the app, as it lies in the compiled program. */
const PALETTE = Buffer.from(
  "#f4f1ea#1d1d1f#6e6e73#ffffff#d92d20#f77f00#fcbf49#ffe8a3" +
    "#2f9e44#8ce07b#0b7285#4cc9f0#1c4fd8#7b2cbf#f06292#8d5524",
);
/** That of a liar, whose every color is black. */
const LIES = Buffer.from("#000000".repeat(PALETTE.length / "#000000".length));

/**
 * Replaces `from` by `to` in the compiled program a member keeps on its disk.
 * The file begins with a hash, which finds damage and not an operator who
 * makes the hash anew: a member can run what it likes on its own machine. It is
 * the others who must not believe it.
 */
function corrupt(node: Node, from: Buffer, to: Buffer): void {
  const kept = join(node.dir, "compiled");
  for (const name of readdirSync(kept)) {
    const file = readFileSync(join(kept, name));
    const at = file.indexOf(from);
    if (at < 0) continue;
    to.copy(file, at);
    file.set(blake3(file.subarray(32)), 0);
    writeFileSync(join(kept, name), file);
  }
}

/** Does `ask` until it succeeds, for at most so many seconds. */
export async function until<T>(ask: () => Promise<T>, seconds: number): Promise<T> {
  const end = performance.now() + seconds * 1_000;
  for (;;) {
    try {
      return await ask();
    } catch (error) {
      if (performance.now() > end) throw error;
      await new Promise((resolve) => setTimeout(resolve, 200));
    }
  }
}
