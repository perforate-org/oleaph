import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";

import { rolldown } from "rolldown";

import { Node, secretOf } from "./node.ts";

/** The runtime's binary: its package has no types. */
const WORKERD = createRequire(import.meta.url)("workerd").default as string;

/** What it reads dates as. */
const DAYS = ["2024-02-29", "2024-02-29"];

/** What is imported as a module of the runtime's own. */
const WASM = "oleaph_web_client_bg.wasm";

/** `worker.ts` as one module, for the space at `url`, whose charter is `charter` if it has one. */
async function bundled(url: string, key: string, charter?: string): Promise<string> {
  const input = new URL("edge/worker.ts", import.meta.url).pathname;
  const define = {
    ORIGIN: JSON.stringify(url),
    KEY: JSON.stringify(key),
    CHARTER: JSON.stringify(charter) ?? "undefined",
  };
  const conditionNames = ["workerd", "import"];
  const wasm = { name: "wasm", resolveId: (id: string) => (id.endsWith(WASM) ? { id: WASM, external: true } : null) };
  const transform = { define };
  const bundle = await rolldown({ input, plugins: [wasm], resolve: { conditionNames }, transform });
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
  modules = [
    (name = "worker.js", esModule = embed "worker.js"),
    (name = "${WASM}", wasm = embed "${WASM}"),
  ],
  compatibilityDate = "2026-09-01",
);
`;

for (const space of ["default", "ledger"]) {
  test(`a worker of Cloudflare's asks all that a program can of ${space}`, async () => {
    const node = await Node.start();
    const dir = mkdtempSync(join(tmpdir(), "oleaph-edge-"));
    const charter = space === "ledger" ? readFileSync(node.charter, "utf8") : undefined;
    const url = `${node.origin}/${space}`;
    writeFileSync(join(dir, "worker.js"), await bundled(url, secretOf(node.client), charter));
    cpSync(new URL(`../web/${WASM}`, import.meta.url), join(dir, WASM));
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
      const at = (key: string) => `http://127.0.0.1:${port}/${key}`;
      const asked = async (key: string) => (await fetch(at(key))).json();
      // At once, and then again: requests may share nothing that one of them waits for.
      for (const keys of [["a", "b", "c"], ["a", "d"]]) {
        for (const told of await Promise.all(keys.map(asked))) {
          assert.deepEqual(told, [4, 2, 2, [1, 2], [3, 4], DAYS, "invalid-argument"]);
        }
      }
      // Nor is another to wait for what one began that was given up half way.
      const given = async (key: string, after: number) =>
        fetch(at(key), { signal: AbortSignal.timeout(after) }).then(
          (response) => response.arrayBuffer(),
          () => {},
        );
      for (const round of [1, 2, 3, 4, 5, 6]) {
        await Promise.all([1, 2, 3].map((nth) => given(`given-${round}-${nth}`, round * 12)));
      }
      assert.deepEqual((await asked("e"))[0], 4);
    } finally {
      // What was given up may still go on.
      runtime.kill("SIGKILL");
      await node[Symbol.asyncDispose]();
      rmSync(dir, { recursive: true });
    }
  });
}
