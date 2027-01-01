import assert from "node:assert/strict";
import { test } from "node:test";
import { gzipSync } from "node:zlib";

import { type OutputChunk, rolldown } from "rolldown";

const ENTRY = "the-program";

/** What a page loads at once of a program that is `source`. */
async function atOnce(source: string): Promise<OutputChunk[]> {
  const program = {
    name: "program",
    resolveId: (id: string) => (id === ENTRY ? id : null),
    load: (id: string) => (id === ENTRY ? source : null),
  };
  const bundle = await rolldown({ input: ENTRY, platform: "browser", plugins: [program] });
  const { output } = await bundle.generate({ format: "esm", minify: true });
  const chunks = new Map(output.flatMap((one) => (one.type === "chunk" ? [[one.fileName, one]] : [])));
  const loaded = new Set([output[0]]);
  for (const { imports } of loaded) {
    imports.forEach((name) => loaded.add(chunks.get(name) ?? assert.fail(name)));
  }
  return [...loaded];
}

const http = new URL("../ts/http/index.ts", import.meta.url).pathname;
const LATER = /temporal-polyfill|post-quantum|oleaph_web_client/;

test("a page loads at once only what every page needs", async () => {
  const chunks = await atOnce(`export { connect, defineMap, t, view } from ${JSON.stringify(http)};`);
  const modules = chunks.flatMap(({ moduleIds }) => moduleIds);
  assert.deepEqual(modules.filter((id) => LATER.test(id)), []);
  const size = chunks.reduce((sum, { code }) => sum + gzipSync(code).length, 0);
  assert.ok(size < 36_000, `${size} bytes`);
});

test("a page that names Temporal has it at once", async () => {
  const chunks = await atOnce(`export { Temporal } from ${JSON.stringify(http)};`);
  const modules = chunks.flatMap(({ moduleIds }) => moduleIds);
  assert.ok(modules.some((id) => id.includes("temporal-polyfill")));
});
