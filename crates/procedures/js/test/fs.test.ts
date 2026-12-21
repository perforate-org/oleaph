// node/fs.cjs, run on Node itself with files put in place of the ones
// `oleaph-js build --files` bundles.

import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { test } from "node:test";

const require = createRequire(import.meta.url);

const MODIFIED = Date.UTC(2026, 11, 21);
const held = (text: string) => Buffer.from(text).toString("base64");
const files = require.resolve("../node/files.cjs");
require.cache[files] = {
  id: files,
  filename: files,
  loaded: true,
  exports: [
    ["/public/css/site.css", MODIFIED, held("body {}\n")],
    ["/public/hello.txt", MODIFIED - 1000, held("hello\n")],
  ],
} as unknown as NodeJS.Module;
const fs = require("../node/fs.cjs");

/** What `stream` reads, as text. */
async function read(stream: NodeJS.ReadableStream): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of stream) chunks.push(Buffer.from(chunk));
  return Buffer.concat(chunks).toString();
}

test("a bundled file reads at its path, from the root or relative to it", () => {
  assert.equal(fs.readFileSync("/public/hello.txt", "utf8"), "hello\n");
  assert.equal(fs.readFileSync("public/hello.txt", { encoding: "utf8" }), "hello\n");
  assert.deepEqual(fs.readFileSync(new URL("file:///public/hello.txt")), Buffer.from("hello\n"));
  assert.ok(fs.existsSync("public/css"));
  assert.ok(!fs.existsSync("public/missing"));
});

test("files and the directories that hold them have their stats", () => {
  const file = fs.statSync("public/hello.txt");
  assert.ok(file.isFile() && !file.isDirectory());
  assert.equal(file.size, 6);
  assert.equal(file.mtime.getTime(), MODIFIED - 1000);
  const directory = fs.statSync("public");
  assert.ok(directory.isDirectory() && !directory.isFile());
  assert.equal(directory.mtimeMs, MODIFIED, "the latest of what it holds");
  assert.equal(fs.statSync("missing", { throwIfNoEntry: false }), undefined);
});

test("a directory lists what it holds", () => {
  assert.deepEqual(fs.readdirSync("/"), ["public"]);
  assert.deepEqual(fs.readdirSync("public"), ["css", "hello.txt"]);
  const [css, hello] = fs.readdirSync("public", { withFileTypes: true });
  assert.ok(css.isDirectory() && hello.isFile());
  assert.equal(hello.parentPath, "/public");
});

test("a lookup fails with the code Node's would", () => {
  const failing = (call: () => unknown, code: string) => assert.throws(call, { code });
  failing(() => fs.readFileSync("public/missing"), "ENOENT");
  failing(() => fs.readFileSync("public/hello.txt/more"), "ENOTDIR");
  failing(() => fs.readFileSync("public"), "EISDIR");
  failing(() => fs.readdirSync("public/hello.txt"), "ENOTDIR");
  failing(() => fs.writeFileSync("public/new.txt", "x"), "EROFS");
  failing(() => fs.accessSync("public/hello.txt", fs.constants.W_OK), "EROFS");
  failing(() => fs.mkdirSync("made"), "EROFS");
});

test("callbacks and promises answer as the calls do", async () => {
  const size = await new Promise((resolve, reject) =>
    fs.stat("public/hello.txt", (error: Error | null, stats: { size: number }) =>
      error === null ? resolve(stats.size) : reject(error),
    ),
  );
  assert.equal(size, 6);
  const missing = await new Promise((resolve) => fs.readFile("missing", (error: { code: string }) => resolve(error.code)));
  assert.equal(missing, "ENOENT");
  assert.equal(await fs.promises.readFile("public/css/site.css", "utf8"), "body {}\n");
  await assert.rejects(fs.promises.writeFile("public/new.txt", "x"), { code: "EROFS" });
  assert.equal(require("../node/fs-promises.cjs"), fs.promises);
  assert.equal(await new Promise((resolve) => fs.exists("public", resolve)), true);
});

test("a read stream reads the file or the range asked", async () => {
  assert.equal(await read(fs.createReadStream("public/hello.txt")), "hello\n");
  assert.equal(await read(fs.createReadStream("public/hello.txt", { start: 1, end: 3 })), "ell");
  await assert.rejects(read(fs.createReadStream("missing")), { code: "ENOENT" });
});
