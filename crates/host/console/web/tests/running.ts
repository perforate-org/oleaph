/** A node and a browser, for the tests that need both. */

import assert from "node:assert/strict";
import { type ChildProcess, spawn } from "node:child_process";
import { join } from "node:path";
import { createInterface } from "node:readline";

import { type Browser, chromium } from "playwright-core";

export const OLEAPH = join(import.meta.dirname, "../../../../../target/debug/oleaph");
/** Two apps that the node's own tests run, which are as good as two versions of one. */
export const WASM = join(import.meta.dirname, "../../../../procedures/wasm/tests");
const CONSOLE = "the console at ";

export interface Running {
  readonly node: ChildProcess;
  /** Where its console is. */
  readonly address: string;
}

/** Runs node 1 of a cluster of its own, which keeps its files in `dir`, with a console and `options` besides. */
export async function run(dir: string, options: readonly string[]): Promise<Running> {
  const own = ["--id", "1", "--dir", dir, "--console", "127.0.0.1:0", "--found"];
  const node = spawn(OLEAPH, ["run", ...own, ...options], { stdio: ["pipe", "pipe", "inherit"] });
  for await (const line of createInterface(node.stdout)) {
    if (line.startsWith(CONSOLE)) {
      return { node, address: line.slice(CONSOLE.length).replace("127.0.0.1", "localhost") };
    }
  }
  assert.fail("the node serves no console");
}

export async function launch(): Promise<Browser> {
  const program = process.env["CHROME_BIN"];
  return await chromium.launch(program === undefined ? {} : { executablePath: program });
}
