#!/usr/bin/env node
// Builds an Oleaph app written in JS into a Wasm component:
//
//   oleaph-js build <entry.js|ts> <out.wasm>
//
// It bundles the entry and what it imports into one module, then
// componentizes it as the `oleaph:app/app` world: the `oleaph:db`
// imports, an HTTP handler and the procedures.

import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { cp, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";

import { rolldown } from "rolldown";
import { componentize } from "@bytecodealliance/componentize-js";

const wit = join(dirname(fileURLToPath(import.meta.url)), "..", "wit");

async function build(entry, out) {
  const scratch = await mkdtemp(join(tmpdir(), "oleaph-js-"));
  try {
    const bundle = await rolldown({
      input: entry,
      platform: "neutral",
      resolve: { mainFields: ["module", "main"], conditionNames: ["import", "default"] },
      external: [/^oleaph:/, /^wasi:/],
    });
    const bundled = join(scratch, "app.js");
    await bundle.write({ file: bundled, format: "esm" });
    await bundle.close();
    // The componentizer reads the WIT in a sandbox that follows no links:
    // `oleaph:db` links to the one the host binds.
    const copied = join(scratch, "wit");
    await cp(wit, copied, { recursive: true, dereference: true });
    const { component } = await componentize({
      sourcePath: bundled,
      witPath: copied,
      worldName: "oleaph:app/app",
    });
    await writeFile(out, component);
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

const [command, entry, out] = process.argv.slice(2);
if (command !== "build" || entry === undefined || out === undefined) {
  console.error("usage: oleaph-js build <entry> <out.wasm>");
  process.exit(2);
}
await build(entry, out);
