import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";

import { rolldown } from "rolldown";

import { Node, secretOf } from "./node.ts";

/** The runtime's binary: its package has no types. */
const WORKERD = createRequire(import.meta.url)("workerd").default as string;

/** `worker.ts` as one module, for a cluster at `origin`. */
async function bundled(origin: string, key: string): Promise<string> {
  const input = new URL("edge/worker.ts", import.meta.url).pathname;
  const define = { ORIGIN: JSON.stringify(origin), KEY: JSON.stringify(key) };
  const conditionNames = ["workerd", "import"];
  const bundle = await rolldown({ input, resolve: { conditionNames }, transform: { define } });
  const { output } = await bundle.generate({ format: "esm", codeSplitting: false });
  return output[0].code;
}

const CONFIG = `using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "worker", worker = .worker),
    (name = "internet", network = (allow = ["public", "private", "local"])),
  ],
  sockets = [(name = "http", address = "127.0.0.1:0", http = (), service = "worker")],
);
const worker :Workerd.Worker = (
  modules = [(name = "worker.js", esModule = embed "worker.js")],
  compatibilityDate = "2026-09-01",
);
`;

test("a worker of Cloudflare's asks all that a program can", async () => {
  const node = await Node.start();
  const dir = mkdtempSync(join(tmpdir(), "oleaph-edge-"));
  writeFileSync(join(dir, "worker.js"), await bundled(node.origin, secretOf(node.client)));
  writeFileSync(join(dir, "config.capnp"), CONFIG);
  const args = ["serve", join(dir, "config.capnp"), "--control-fd=1"];
  const runtime = spawn(WORKERD, args, { stdio: ["ignore", "pipe", "inherit"] });
  try {
    let port = 0;
    for await (const line of createInterface({ input: runtime.stdout })) {
      const said = JSON.parse(line) as { event: string; port: number };
      if (said.event === "listen") {
        ({ port } = said);
        break;
      }
    }
    const asked = async (key: string) => (await fetch(`http://127.0.0.1:${port}/${key}`)).json();
    // At once, and then again: requests may share nothing that one of them waits for.
    for (const keys of [["a", "b", "c"], ["a", "d"]]) {
      for (const told of await Promise.all(keys.map(asked))) {
        assert.deepEqual(told, [4, 2, 2, [1, 2], [3, 4], "invalid-argument"]);
      }
    }
  } finally {
    runtime.kill();
    await node[Symbol.asyncDispose]();
    rmSync(dir, { recursive: true });
  }
});
