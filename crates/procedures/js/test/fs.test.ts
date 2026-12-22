// node/fs.cjs, run on Node itself with files put in place of the ones
// `oleaph-js build --files` bundles, and a space kept in memory in place
// of the app's.

import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { test } from "node:test";

const require = createRequire(import.meta.url);

/** Puts `exports` in place of the module at `relative`. */
function replacing(relative: string, exports: unknown): void {
  const at = require.resolve(relative);
  require.cache[at] = { id: at, filename: at, loaded: true, exports } as unknown as NodeJS.Module;
}

const MODIFIED = Date.UTC(2026, 11, 21);
const held = (text: string) => Buffer.from(text).toString("base64");
replacing("../node/files.cjs", [
  ["/public/css/site.css", MODIFIED, held("body {}\n")],
  ["/public/hello.txt", MODIFIED - 1000, held("hello\n")],
]);

/** The app's space: records by path, and whether the call may write. */
const records = new Map<string, Uint8Array>();
let readOnly = false;
class Refused extends Error {
  override name = "Refused";
  refusal = "read-only";
}
const refusing = () => {
  if (readOnly) throw new Refused();
};
replacing("../node/space.cjs", {
  read: (at: string) => records.get(at),
  write: (at: string, record: Uint8Array) => {
    refusing();
    records.set(at, record);
  },
  remove: (at: string) => {
    refusing();
    records.delete(at);
  },
  under: (at: string) =>
    [...records].filter(([key]) => key.startsWith(at) && key !== at).sort(([a], [b]) => (a < b ? -1 : 1)),
  readOnly: (error: unknown) => error instanceof Refused,
});
const fs = require("../node/fs.cjs");

/** Runs `check` on a fresh space. */
function fresh(check: () => void | Promise<void>): () => void | Promise<void> {
  return () => {
    records.clear();
    readOnly = false;
    return check();
  };
}

/** What `stream` reads, as text. */
async function read(stream: NodeJS.ReadableStream): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of stream) chunks.push(Buffer.from(chunk));
  return Buffer.concat(chunks).toString();
}

const failing = (call: () => unknown, code: string) => assert.throws(call, { code });

test("a bundled file reads at its path, from the root or relative to it", fresh(() => {
  assert.equal(fs.readFileSync("/public/hello.txt", "utf8"), "hello\n");
  assert.equal(fs.readFileSync("public/hello.txt", { encoding: "utf8" }), "hello\n");
  assert.deepEqual(fs.readFileSync(new URL("file:///public/hello.txt")), Buffer.from("hello\n"));
  assert.ok(fs.existsSync("public/css"));
  assert.ok(!fs.existsSync("public/missing"));
}));

test("files and the directories that hold them have their stats", fresh(() => {
  const file = fs.statSync("public/hello.txt");
  assert.ok(file.isFile() && !file.isDirectory());
  assert.equal(file.size, 6);
  assert.equal(file.mtime.getTime(), MODIFIED - 1000);
  const directory = fs.statSync("public");
  assert.ok(directory.isDirectory() && !directory.isFile());
  assert.equal(directory.mtimeMs, MODIFIED, "the latest of what it holds");
  assert.equal(fs.statSync("missing", { throwIfNoEntry: false }), undefined);
}));

test("a directory lists what it holds", fresh(() => {
  assert.deepEqual(fs.readdirSync("/"), ["public"]);
  assert.deepEqual(fs.readdirSync("public"), ["css", "hello.txt"]);
  const [css, hello] = fs.readdirSync("public", { withFileTypes: true });
  assert.ok(css.isDirectory() && hello.isFile());
  assert.equal(hello.parentPath, "/public");
}));

test("a lookup fails with the code Node's would", fresh(() => {
  failing(() => fs.readFileSync("public/missing"), "ENOENT");
  failing(() => fs.readFileSync("public/hello.txt/more"), "ENOTDIR");
  failing(() => fs.readFileSync("public"), "EISDIR");
  failing(() => fs.readdirSync("public/hello.txt"), "ENOTDIR");
}));

test("what is written reads back, over what was bundled", fresh(() => {
  fs.writeFileSync("public/new.txt", "made");
  fs.appendFileSync("public/new.txt", Buffer.from(" more"));
  assert.equal(fs.readFileSync("public/new.txt", "utf8"), "made more");
  fs.writeFileSync("public/hello.txt", "hi");
  assert.equal(fs.readFileSync("public/hello.txt", "utf8"), "hi");
  assert.equal(fs.statSync("public/hello.txt").size, 2);
  assert.deepEqual(fs.readdirSync("public"), ["css", "hello.txt", "new.txt"]);
  failing(() => fs.writeFileSync("public/new.txt", "again", { flag: "wx" }), "EEXIST");
  failing(() => fs.writeFileSync("nowhere/new.txt", "x"), "ENOENT");
  failing(() => fs.writeFileSync("public/hello.txt/new.txt", "x"), "ENOTDIR");
  failing(() => fs.writeFileSync("public", "x"), "EISDIR");
}));

test("directories are made, listed and removed", fresh(() => {
  assert.equal(fs.mkdirSync("data/notes/today", { recursive: true }), "/data");
  assert.equal(fs.mkdirSync("data", { recursive: true }), undefined);
  failing(() => fs.mkdirSync("data"), "EEXIST");
  failing(() => fs.mkdirSync("more/deep"), "ENOENT");
  fs.writeFileSync("data/notes/a.txt", "a");
  assert.deepEqual(fs.readdirSync("/"), ["data", "public"]);
  assert.deepEqual(fs.readdirSync("data/notes"), ["a.txt", "today"]);
  failing(() => fs.rmdirSync("data/notes"), "ENOTEMPTY");
  fs.rmdirSync("data/notes/today");
  failing(() => fs.rmSync("data"), "EISDIR");
  fs.rmSync("data", { recursive: true });
  assert.deepEqual(fs.readdirSync("/"), ["public"]);
  assert.equal(records.size, 0, "nothing is left of what was written");
  fs.rmSync("data", { force: true });
  failing(() => fs.rmSync("data"), "ENOENT");
}));

test("a bundled file or directory can be removed, and made again", fresh(() => {
  fs.unlinkSync("public/hello.txt");
  assert.ok(!fs.existsSync("public/hello.txt"));
  assert.deepEqual(fs.readdirSync("public"), ["css"]);
  fs.rmSync("public/css", { recursive: true });
  assert.deepEqual(fs.readdirSync("public"), []);
  failing(() => fs.readFileSync("public/css/site.css"), "ENOENT");
  fs.mkdirSync("public/css");
  assert.deepEqual(fs.readdirSync("public/css"), [], "made again, it is empty");
  fs.writeFileSync("public/hello.txt", "back");
  assert.equal(fs.readFileSync("public/hello.txt", "utf8"), "back");
  failing(() => fs.unlinkSync("public"), "EISDIR");
}));

test("files and directories move and copy", fresh(() => {
  fs.renameSync("public/hello.txt", "public/moved.txt");
  assert.equal(fs.readFileSync("public/moved.txt", "utf8"), "hello\n");
  assert.ok(!fs.existsSync("public/hello.txt"));
  fs.mkdirSync("kept");
  fs.renameSync("public", "kept/public");
  assert.deepEqual(fs.readdirSync("/"), ["kept"]);
  assert.equal(fs.readFileSync("kept/public/css/site.css", "utf8"), "body {}\n");
  failing(() => fs.renameSync("kept", "kept/inner"), "EINVAL");
  fs.copyFileSync("kept/public/moved.txt", "copy.txt");
  failing(() => fs.copyFileSync("copy.txt", "copy.txt", fs.constants.COPYFILE_EXCL), "EEXIST");
  fs.truncateSync("copy.txt", 3);
  assert.equal(fs.readFileSync("copy.txt", "utf8"), "hel");
  fs.utimesSync("copy.txt", 0, new Date(MODIFIED));
  assert.equal(fs.statSync("copy.txt").mtimeMs, MODIFIED);
}));

test("a call that only reads may not write", fresh(() => {
  readOnly = true;
  failing(() => fs.writeFileSync("public/new.txt", "x"), "EROFS");
  failing(() => fs.mkdirSync("made"), "EROFS");
  failing(() => fs.unlinkSync("public/hello.txt"), "EROFS");
  assert.equal(fs.readFileSync("public/hello.txt", "utf8"), "hello\n");
}));

test("callbacks and promises answer as the calls do", fresh(async () => {
  const size = await new Promise((resolve, reject) =>
    fs.stat("public/hello.txt", (error: Error | null, stats: { size: number }) =>
      error === null ? resolve(stats.size) : reject(error),
    ),
  );
  assert.equal(size, 6);
  const missing = await new Promise((resolve) => fs.readFile("missing", (error: { code: string }) => resolve(error.code)));
  assert.equal(missing, "ENOENT");
  await fs.promises.writeFile("public/new.txt", "x");
  assert.equal(await fs.promises.readFile("public/new.txt", "utf8"), "x");
  assert.equal(require("../node/fs-promises.cjs"), fs.promises);
  assert.equal(await new Promise((resolve) => fs.exists("public", resolve)), true);
}));

test("streams read the file or the range asked, and write it", fresh(async () => {
  assert.equal(await read(fs.createReadStream("public/hello.txt")), "hello\n");
  assert.equal(await read(fs.createReadStream("public/hello.txt", { start: 1, end: 3 })), "ell");
  await assert.rejects(read(fs.createReadStream("missing")), { code: "ENOENT" });
  const stream = fs.createWriteStream("streamed.txt");
  stream.write("one ");
  stream.write(Buffer.from("two"));
  await new Promise((resolve) => stream.end(resolve));
  assert.equal(fs.readFileSync("streamed.txt", "utf8"), "one two");
  assert.equal(stream.bytesWritten, 7);
}));
