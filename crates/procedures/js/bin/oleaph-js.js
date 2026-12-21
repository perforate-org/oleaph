#!/usr/bin/env node
// Builds an Oleaph app written in JS into a Wasm component:
//
//   oleaph-js build <entry.js|ts> <out.wasm>
//
// It bundles the entry and what it imports into one module, then
// componentizes it as the `oleaph:app/app` world: the `oleaph:db`
// imports, an HTTP handler and the procedures.
//
// Node's builtins are bundled as an app has them: unenv's, with node/
// in their place where an app needs more (an HTTP server, hashes) or
// less (a process, compression, encodings past what TextDecoder knows).

import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { cp, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";

import { rolldown } from "rolldown";
import { defineEnv } from "unenv";
import { engineCompatPlugin } from "@bytecodealliance/jco/bundle";
import { componentize } from "@bytecodealliance/componentize-js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const wit = join(root, "wit");
const sdk = createRequire(import.meta.url);
const MIME_DB_UNPACKED = join(root, "node", "mime-db.cjs");

/** The builtins and packages bundled in place of what an app imports. */
function aliases() {
  const node = (file) => join(root, "node", file);
  const stream = join(dirname(sdk.resolve("readable-stream/package.json")), "lib/ours/browser.js");
  const own = {
    crypto: node("crypto.mjs"),
    events: sdk.resolve("events/events.js"),
    http: node("http.cjs"),
    process: node("process.cjs"),
    stream,
    zlib: node("zlib.cjs"),
  };
  const alias = { ...unenv.alias };
  for (const [name, path] of Object.entries(own)) {
    alias[name] = path;
    alias[`node:${name}`] = path;
  }
  // Packages that read what the app's engine has not (V8's call sites) or
  // carry what an app would not use (tables of encodings).
  alias.depd = node("depd.cjs");
  alias["iconv-lite"] = node("iconv-lite.cjs");
  alias["process/"] = own.process;
  return alias;
}

const { env: unenv } = defineEnv({ nodeCompat: true, npmShims: false, resolve: true });

/**
 * mime-db with only the types a lookup can find, by extension or charset,
 * packed in one string: the rest is most of it, and as objects the engine
 * keeps all of it in the app's memory.
 */
const mimeDb = {
  name: "oleaph-mime-db",
  transform: {
    filter: { id: /[\\/]mime-db[\\/]db\.json$/ },
    handler(code) {
      const lines = [];
      for (const [type, entry] of Object.entries(JSON.parse(code))) {
        if (entry.extensions !== undefined || entry.charset !== undefined) {
          const compressible = entry.compressible === undefined ? "" : String(Number(entry.compressible));
          const fields = [entry.extensions ?? [], entry.charset ?? "", compressible, entry.source ?? ""];
          lines.push([type, ...fields].join(" "));
        }
      }
      return { code: `module.exports = require(${JSON.stringify(MIME_DB_UNPACKED)})(${JSON.stringify(lines.join("\n"))});`, moduleType: "js" };
    },
  },
};

async function build(entry, out) {
  const scratch = await mkdtemp(join(tmpdir(), "oleaph-js-"));
  try {
    const bundle = await rolldown({
      input: entry,
      platform: "neutral",
      resolve: { mainFields: ["module", "main"], alias: aliases() },
      transform: { inject: { ...unenv.inject, process: join(root, "node", "process.cjs") } },
      external: [/^oleaph:/, /^wasi:/],
      plugins: [engineCompatPlugin(), mimeDb],
    });
    const bundled = join(scratch, "app.js");
    await bundle.write({ file: bundled, format: "esm", minify: true });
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
