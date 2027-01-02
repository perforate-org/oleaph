// The builtins oleaph-js bundles in place of Node's, run on Node itself:
// what they require (events, stream, buffer) is Node's here.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";
import { test } from "node:test";

const require = createRequire(import.meta.url);

type Served = (request: Request) => Promise<Response>;
type Handler = (req: any, res: any) => void;

const http = require("../node/http.cjs");
const served: Served = http[Symbol.for("oleaph.served")];
const iconv = require("../node/iconv-lite.cjs");
const unpacked: (packed: string) => Record<string, unknown> = require("../node/mime-db.cjs");
const process = require("../node/process.cjs");

/** Listens with `handler`, as `app.listen()` does, and closes after. */
async function listening<T>(handler: Handler, run: () => Promise<T>): Promise<T> {
  const server = http.createServer(handler).listen(3000);
  try {
    return await run();
  } finally {
    server.close();
  }
}

test("a call is answered by the server that listens", async () => {
  const handler: Handler = (req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      res.setHeader("Content-Type", "text/plain");
      res.appendHeader("Set-Cookie", "a=1");
      res.appendHeader("Set-Cookie", "b=2");
      res.statusCode = 201;
      res.end(`${req.method} ${req.url} ${req.headers["content-length"]} ${Buffer.concat(chunks)}`);
    });
  };
  const response = await listening(handler, () =>
    served(new Request("http://localhost/a/b?c=d", { method: "POST", body: "said" })),
  );
  assert.equal(response.status, 201);
  assert.equal(response.statusText, "Created");
  assert.equal(response.headers.get("content-type"), "text/plain");
  assert.deepEqual(response.headers.getSetCookie(), ["a=1", "b=2"]);
  assert.equal(await response.text(), "POST /a/b?c=d 4 said");
});

test("a response written in parts, with writeHead, is answered whole", async () => {
  const handler: Handler = (req, res) => {
    res.writeHead(202, "Taken", { "x-one": "1" });
    res.write("one ");
    res.end(Buffer.from("two"));
  };
  const response = await listening(handler, () => served(new Request("http://localhost/")));
  assert.equal(response.status, 202);
  assert.equal(response.statusText, "Taken");
  assert.equal(response.headers.get("x-one"), "1");
  assert.equal(await response.text(), "one two");
});

test("a HEAD and a 204 are answered without a body", async () => {
  const handler: Handler = (req, res) => {
    res.statusCode = req.url === "/none" ? 204 : 200;
    res.end("ignored");
  };
  for (const [method, path] of [["HEAD", "/"], ["GET", "/none"]] as const) {
    const response = await listening(handler, () =>
      served(new Request(`http://localhost${path}`, { method })),
    );
    assert.equal(await response.text(), "", `${method} ${path}`);
  }
});

test("without a server that listens, a call is not found", async () => {
  const response = await served(new Request("http://localhost/"));
  assert.equal(response.status, 404);
});

test("iconv-lite decodes what TextDecoder knows and refuses the rest", () => {
  assert.equal(iconv.decode(Buffer.from("caf\xe9", "latin1"), "ISO-8859-1"), "café");
  assert.equal(iconv.decode(Buffer.from("café"), "UTF-8"), "café");
  const decoder = iconv.getDecoder("utf8");
  const bytes = Buffer.from("é");
  assert.equal(decoder.write(bytes.subarray(0, 1)) + decoder.write(bytes.subarray(1)) + decoder.end(), "é");
  assert.equal(iconv.encodingExists("utf-16le"), true);
  assert.equal(iconv.encodingExists("shift_jis"), false);
  assert.throws(() => iconv.getDecoder("shift_jis"), /^Error: Encoding not recognized: /);
});

test("mime-db unpacks as mime-db lays its types out", () => {
  const db = unpacked(["application/json json  1 iana", "text/html html,htm UTF-8 1 iana", "x/y    "].join("\n"));
  assert.deepEqual(db["application/json"], { source: "iana", compressible: true, extensions: ["json"] });
  assert.deepEqual(db["text/html"], {
    source: "iana",
    charset: "UTF-8",
    compressible: true,
    extensions: ["html", "htm"],
  });
  assert.deepEqual(db["x/y"], {});
});

test("the process has no environment and works at the root", () => {
  assert.equal(process.cwd(), "/");
  assert.deepEqual(process.env, {});
  const [seconds, nanoseconds] = process.hrtime();
  assert.ok(seconds >= 0 && nanoseconds >= 0 && nanoseconds < 1e9);
  assert.throws(() => process.exit(0), /not available in Oleaph apps/);
});

test("in a call the console logs at its level, and what is random comes from the host", () => {
  // As the app's engine has it: `stack` is a getter that names the places alone,
  // and what is logged goes to the host.
  const run = `
    import { registerHooks } from "node:module";
    const said = [];
    globalThis.print = (level, text) => said.push([level, text]);
    globalThis.getInsecureRandomU64 = () => 3n << 62n;
    registerHooks({
      resolve: (name, context, next) => /^(oleaph|wasi):/.test(name)
        ? { url: "data:text/javascript,export const { print, getInsecureRandomU64 } = globalThis;", shortCircuit: true }
        : next(name, context),
    });
    const places = "draw@app.js:1:2\\n@app.js:3:4\\n";
    delete Error.captureStackTrace;
    Object.defineProperty(Error.prototype, "stack", { configurable: true, get: () => places });
    console.error = (...words) => said.push(words);
    await import(${JSON.stringify(new URL("../node/globals.mjs", import.meta.url).href)});
    const error = Object.create(TypeError.prototype, { message: { value: "no item" } });
    console.error("so", error);
    for (const end of globalThis[Symbol.for("oleaph.building")]) end();
    for (const level of ["debug", "log", "info", "warn", "error"]) console[level](level, { at: 1 });
    console.log(Math.random());
    // Where it is traced from is told as Node has it, which is this script.
    console.trace("here");
    said.push(said.pop().map((text) => text.split("\\n")[0]));
    process.stdout.write(JSON.stringify(said));
  `;
  const said = execFileSync(globalThis.process.execPath, ["--input-type=module", "--eval", run], { encoding: "utf8" });
  const places = "    at draw (app.js:1:2)\n    at app.js:3:4";
  assert.deepEqual(JSON.parse(said), [
    [`so TypeError: no item\n${places}`],
    ["debug", 'debug {"at":1}'],
    ["info", 'log {"at":1}'],
    ["info", 'info {"at":1}'],
    ["warn", 'warn {"at":1}'],
    ["error", 'error {"at":1}'],
    ["info", "0.75"],
    ["debug", "here Error: trace"],
  ]);
});
