#!/usr/bin/env node
// Builds an Oleaph app written in JS into a Wasm component:
//
//   oleaph-js build <entry.js|ts> <out.wasm> [--files <dir>]... [--locales <tag>,...]
//
// It bundles the entry and what it imports into one module, then
// componentizes it as the `oleaph:app/app` world: the `oleaph:db`
// imports, an HTTP handler and the procedures.
//
// The files under each `--files` directory are bundled too, for `fs` to
// read: each at its path under the directory the build runs in, which is
// the app's working directory, `/`.
//
// An app that asks GQL or SQL (`db.gql`, `db.sql`) carries the engine that answers it,
// engine.wasm beside this package's package.json: the repository builds it with
// `crates/procedures/engine/build.sh crates/procedures/js/engine.wasm`.
//
// Node's builtins are bundled as an app has them: unenv's, with node/
// in their place where an app needs more (an HTTP server, hashes) or
// less (a process, compression, encodings past what TextDecoder knows).
// So are `Temporal` and `Intl`, which the app's engine has not either, and
// the small parts of the language and the web it lacks (node/globals.mjs,
// node/normalize.mjs). `Intl` formats in the languages `--locales` names,
// the first of them where an app names none: English (`en`) unless given.

import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { dirname, join, relative, resolve, sep } from "node:path";
import { cp, mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";

import { rolldown } from "rolldown";
import { defineEnv } from "unenv";
import { engineCompatPlugin } from "@bytecodealliance/jco/bundle";
import { componentize } from "@bytecodealliance/componentize-js";

import { localesModule } from "./intl-data.js";
import { normalModule } from "./normal-data.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const wit = join(root, "wit");
const sdk = createRequire(import.meta.url);
const MIME_DB_UNPACKED = join(root, "node", "mime-db.cjs");
const FILES = join(root, "node", "files.cjs");
const TEMPORAL_INTL = join(root, "node", "temporal-intl.mjs");
const INTL = join(root, "node", "intl.mjs");
const LOCALES = join(root, "node", "locales.mjs");
const NORMAL = join(root, "node", "normal.mjs");
const GLOBALS = join(root, "node", "globals.mjs");
const NORMALIZE = join(root, "node", "normalize.mjs");

/** Where an app's module says it lies: in the working directory, `/`. */
const APP_URL = "file:///app.js";

/** What an app that asks GQL or SQL imports any of, and the engine that answers it. */
const ASKING = ["oleaph:db/gql@0.1.0", "oleaph:db/cached@0.1.0"];
const ENGINE = join(root, "engine.wasm");
/** The custom section of an app's component that carries its engine. */
const ENGINE_SECTION = "oleaph:gql";

/** The builtins and packages bundled in place of what an app imports. */
function aliases() {
  const node = (file) => join(root, "node", file);
  const stream = join(dirname(sdk.resolve("readable-stream/package.json")), "lib/ours/browser.js");
  const own = {
    crypto: node("crypto.mjs"),
    events: sdk.resolve("events/events.js"),
    fs: node("fs.cjs"),
    "fs/promises": node("fs-promises.cjs"),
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

/** The polyfill of `Temporal`, with node/temporal-intl.mjs for the `Intl` it reads. */
const temporal = {
  name: "oleaph-temporal",
  transform: {
    filter: { id: /[\\/]temporal-polyfill[\\/].*\.js$/, code: /\bIntl\b/ },
    handler: (code) => ({ code: `import { Intl } from ${JSON.stringify(TEMPORAL_INTL)};\n${code}` }),
  },
};

/** The module that `make` writes, in place of the one of node/ at `path`. */
function generated(path, make) {
  return {
    name: "oleaph-generated",
    load: {
      filter: { id: /[\\/]node[\\/]\w+\.mjs$/ },
      handler: (id) => (id === path ? { code: make(), moduleType: "js" } : null),
    },
  };
}

/**
 * `module`, which gives the language's own objects the methods that `named`
 * finds, for each module that names one: an app that does not is not to
 * carry it. A name the module computes is missed.
 */
function methods(name, named, module) {
  const start = JSON.stringify(module);
  return {
    name: `oleaph-${name}`,
    transform: {
      filter: { code: named },
      handler(code, id) {
        if (id.startsWith(join(root, "node") + sep)) return null;
        // `require` stands in a module of either kind.
        return { code: `require(${start});${code}` };
      },
    },
  };
}

const normalize = methods("normalize", /\.normalize\??\.?\(\s*(?:\)|["'`]NF)/, NORMALIZE);
const localized = methods("localized", /\.toLocale(?:Date|Time)?String\b/, INTL);

/** The module that is bundled: `entry`, after what the engine lacks is there. */
function started(entry) {
  const START = "\0oleaph-start";
  return {
    name: "oleaph-start",
    resolveId: (source) => (source === START ? { id: START, moduleSideEffects: true } : null),
    load(id) {
      if (id !== START) return null;
      const from = JSON.stringify(resolve(entry));
      return { code: `import ${JSON.stringify(GLOBALS)};\nexport * from ${from};`, moduleType: "js" };
    },
    input: START,
  };
}

/** Every file under `directory`, following links, as absolute paths. */
async function walked(directory) {
  const found = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const at = join(directory, entry.name);
    if ((await stat(at)).isDirectory()) {
      found.push(...(await walked(at)));
    } else {
      found.push(at);
    }
  }
  return found;
}

/**
 * The files under `directories`, as node/fs.cjs reads them: each at its
 * path under the working directory, which must hold it.
 */
async function gathered(directories) {
  const files = [];
  for (const directory of directories) {
    for (const at of await walked(resolve(directory))) {
      const under = relative(process.cwd(), at);
      if (under.startsWith("..") || resolve(under) !== at) {
        throw new Error(`${at} lies outside the directory the build runs in`);
      }
      const { mtimeMs } = await stat(at);
      const bytes = await readFile(at);
      files.push([`/${under.split(sep).join("/")}`, Math.floor(mtimeMs), bytes.toString("base64")]);
    }
  }
  return files.sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0));
}

/** The packages that load a native addon: a `.node` file built for a machine. */
const NATIVE_LOADERS = new Set(["bindings", "node-gyp-build", "node-gyp-build-optional-packages", "@mapbox/node-pre-gyp", "node-pre-gyp", "prebuild-install"]);

/** The package a module at `id` belongs to. */
function packageOf(id) {
  const at = id?.lastIndexOf("node_modules/") ?? -1;
  if (at === -1) return "the app";
  const [scope, name] = id.slice(at + "node_modules/".length).split("/");
  return scope.startsWith("@") ? `${scope}/${name}` : scope;
}

/**
 * Native addons, in place of which a module that throws when required: an
 * app runs on every replica as Wasm, where no machine code loads, so a
 * package that falls back to JavaScript (as most do, in a try) still works,
 * and one that does not fails when it loads, naming the addon. The build
 * names the packages that asked for one.
 */
function nativeAddons(asked) {
  const PREFIX = "\0oleaph-native:";
  return {
    name: "oleaph-native-addons",
    resolveId(source, importer) {
      if (!source.endsWith(".node") && !NATIVE_LOADERS.has(source)) return null;
      asked.add(`${packageOf(importer)} (${source})`);
      return { id: `${PREFIX}${source}` };
    },
    load(id) {
      if (!id.startsWith(PREFIX)) return null;
      const name = JSON.stringify(id.slice(PREFIX.length));
      return {
        code: `const error = new Error(\`native addon \${${name}} is not available in Oleaph apps: use a package in JavaScript\`);
error.code = "ERR_OLEAPH_NATIVE_ADDON";
throw error;`,
        moduleType: "js",
      };
    },
  };
}

/** node/fs.cjs's files: those `--files` names, in place of none. */
function files(held) {
  return {
    name: "oleaph-files",
    load: {
      filter: { id: /[\\/]node[\\/]files\.cjs$/ },
      handler(id) {
        if (id !== FILES) return null;
        return { code: `module.exports = ${JSON.stringify(held)};`, moduleType: "js" };
      },
    },
  };
}

/** `value` in LEB128, as Wasm writes a length. */
function leb128(value) {
  const bytes = [];
  for (let left = value; ; ) {
    const low = left % 128;
    left = Math.floor(left / 128);
    bytes.push(left === 0 ? low : low + 128);
    if (left === 0) return Uint8Array.from(bytes);
  }
}

/** `component` with the custom section `name` that holds `data`. */
function withSection(component, name, data) {
  const named = Buffer.from(name);
  const length = leb128(named.length);
  const size = leb128(length.length + named.length + data.length);
  return Buffer.concat([component, Uint8Array.of(0), size, length, named, data]);
}

/** The engine an app that asks GQL or SQL carries. */
async function engine() {
  try {
    return await readFile(ENGINE);
  } catch (cause) {
    throw new Error(`the app asks the graph, and ${ENGINE} is not built`, { cause });
  }
}

async function build({ entry, out, directories, languages }) {
  const asked = new Set();
  const locales = localesModule(languages);
  const scratch = await mkdtemp(join(tmpdir(), "oleaph-js-"));
  try {
    const { input, ...start } = started(entry);
    const bundle = await rolldown({
      input,
      platform: "neutral",
      resolve: { mainFields: ["module", "main"], alias: aliases() },
      transform: {
        inject: {
          ...unenv.inject,
          process: join(root, "node", "process.cjs"),
          Temporal: [join(root, "node", "temporal.mjs"), "Temporal"],
          Intl: [INTL, "Intl"],
        },
        define: { "import.meta.url": JSON.stringify(APP_URL) },
      },
      external: [/^oleaph:/, /^wasi:/],
      // An app that never asks the graph is not to carry the engine.
      treeshake: { moduleSideEffects: [{ test: /^oleaph:db\/(gql|cached)@/, sideEffects: false }] },
      plugins: [start, engineCompatPlugin(), mimeDb, temporal, normalize, localized, generated(LOCALES, () => locales), generated(NORMAL, normalModule), files(await gathered(directories)), nativeAddons(asked)],
    });
    const bundled = join(scratch, "app.js");
    const { output } = await bundle.write({ file: bundled, format: "esm", minify: true, codeSplitting: false });
    await bundle.close();
    const asks = output.some((chunk) => chunk.type === "chunk" && ASKING.some((name) => chunk.imports.includes(name)));
    for (const addon of asked) {
      console.warn(`oleaph-js: ${addon} asks for a native addon, which fails when it loads`);
    }
    // The componentizer reads the WIT in a sandbox that follows no links:
    // `oleaph:db` links to the one the host binds.
    const copied = join(scratch, "wit");
    await cp(wit, copied, { recursive: true, dereference: true });
    const { component } = await componentize({
      sourcePath: bundled,
      witPath: copied,
      worldName: "oleaph:app/app",
    });
    await writeFile(out, asks ? withSection(component, ENGINE_SECTION, await engine()) : component);
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

/** The command line: `build <entry> <out.wasm> [--files <dir>]... [--locales <tag>,...]`. */
function parsed(args) {
  const [command, entry, out, ...rest] = args;
  if (command !== "build" || entry === undefined || out === undefined) return undefined;
  const directories = [];
  let languages = ["en"];
  for (let at = 0; at < rest.length; at += 2) {
    const value = rest[at + 1];
    if (value === undefined) return undefined;
    if (rest[at] === "--files") directories.push(value);
    else if (rest[at] === "--locales") languages = value.split(",");
    else return undefined;
  }
  return { entry, out, directories, languages };
}

const asked = parsed(process.argv.slice(2));
if (asked === undefined) {
  console.error("usage: oleaph-js build <entry> <out.wasm> [--files <dir>]... [--locales <tag>,...]");
  process.exit(2);
}
await build(asked);
