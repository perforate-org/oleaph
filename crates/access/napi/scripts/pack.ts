// Packs what `npm install @oleaph/client` takes, as tarballs in the directory
// it is given: `@oleaph/data`, `@oleaph/signer`, `@oleaph/client`, and a package
// for each platform the native half was built for, of which npm installs the one that
// fits.
//
// Node strips the types of no file under `node_modules`, so the packages hold
// JavaScript and declarations made here, while the sources stay what this
// repository runs. A package stays `private`, which npm refuses to publish,
// for as long as its source is.

import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

type Manifest = Record<string, unknown> & {
  name: string;
  description: string;
  exports: string | Record<string, string>;
  /** What each name is under the conditions that it is imported on. */
  imports?: Record<string, Record<string, string>>;
};

const CLIENT = resolve(import.meta.dirname, "..");
const DATA = resolve(CLIENT, "../data/js");
const SIGNER = resolve(CLIENT, "../http/js");
const REPOSITORY = resolve(CLIENT, "../../..");
const NATIVE = join(CLIENT, "native");
/** The client as WebAssembly, as `npm run build:web` makes it. */
const WEB = join(CLIENT, "web");
const WEB_FILES = ["oleaph_web_client.js", "oleaph_web_client.d.ts", "oleaph_web_client_bg.wasm"];

/** The native half as `napi build --platform` names it. */
const BUILT = /^oleaph\.(?<os>[a-z0-9]+)-(?<cpu>[a-z0-9]+)(?:-(?<abi>[a-z]+))?\.node$/;
const LICENSES = ["LICENSE-APACHE", "LICENSE-MIT"];
/** The licenses of all that is linked into the native half, or into the WebAssembly. */
const LINKED = "THIRD-PARTY-LICENSES.txt";
const LIBC: Readonly<Record<string, string>> = { gnu: "glibc", musl: "musl" };

const [given] = process.argv.slice(2);
if (given === undefined) throw new Error("usage: node scripts/pack.ts <directory for the tarballs>");
const out = resolve(given);
mkdirSync(out, { recursive: true });

const stage = mkdtempSync(join(tmpdir(), "oleaph-pack-"));
try {
  const version = workspaceVersion();
  const client = manifest(CLIENT);
  const platforms = readdirSync(NATIVE)
    .map((file) => BUILT.exec(file))
    .filter((built) => built !== null)
    .map((built) => platform(client, version, built));
  if (platforms.length === 0) throw new Error(`nothing built in ${NATIVE}`);

  for (const source of [DATA, SIGNER]) {
    library(source, "src", version, { dependencies: manifest(source)["dependencies"] });
  }
  const packed = library(CLIENT, "ts", version, {
    dependencies: { ...(client["dependencies"] as object), "@oleaph/data": version, "@oleaph/signer": version },
    optionalDependencies: Object.fromEntries(platforms.map((name) => [name, version])),
  });
  for (const file of ["binding.cjs", "binding.d.cts"]) cpSync(join(NATIVE, file), join(packed, "native", file));
  for (const file of [...WEB_FILES, LINKED]) cpSync(join(WEB, file), join(packed, "web", file));

  for (const name of readdirSync(stage)) {
    execFileSync("npm", ["pack", "--silent", "--pack-destination", out], { cwd: join(stage, name), stdio: "inherit" });
  }
} finally {
  rmSync(stage, { recursive: true });
}

/** The version of every crate and package of this repository. */
function workspaceVersion(): string {
  const cargo = ["metadata", "--no-deps", "--format-version", "1", "--manifest-path", join(CLIENT, "Cargo.toml")];
  const read = JSON.parse(execFileSync("cargo", cargo, { encoding: "utf8", maxBuffer: 1 << 28 }));
  const crate = read.packages.find((one: { name: string }) => one.name === "oleaph-napi");
  return crate.version;
}

function manifest(source: string): Manifest {
  return JSON.parse(readFileSync(join(source, "package.json"), "utf8"));
}

/** A package's directory, with its manifest and the licenses in it. */
function staged(manifest: Record<string, unknown> & { name: string }): string {
  const directory = join(stage, manifest.name.replace("/", "-"));
  mkdirSync(directory);
  writeFileSync(join(directory, "package.json"), `${JSON.stringify(manifest, undefined, 2)}\n`);
  for (const license of LICENSES) cpSync(join(REPOSITORY, license), join(directory, license));
  return directory;
}

/** Stages the package in `source`, its TypeScript under `from` compiled. */
function library(source: string, from: string, version: string, needs: Record<string, unknown>): string {
  const { scripts: _, devDependencies: __, dependencies: ___, napi: ____, exports, imports, ...kept } = manifest(source);
  const entries = Object.entries(typeof exports === "string" ? { ".": exports } : exports);
  const directory = staged({
    ...kept,
    version,
    exports: Object.fromEntries(entries.map(([entry, file]) => [entry, compiled(file, from)])),
    ...(imports === undefined ? {} : { imports: conditional(imports, from) }),
    files: ["dist", "native", "web", ...LICENSES],
    ...needs,
  });
  cpSync(join(source, "README.md"), join(directory, "README.md"));
  const config = join(source, "tsconfig.pack.json");
  const tsc = join(CLIENT, "node_modules/typescript/bin/tsc");
  const options = ["--project", config, "--rootDir", join(source, from), "--outDir", join(directory, "dist")];
  execFileSync(process.execPath, [tsc, ...options], { stdio: "inherit" });
  return directory;
}

/** The `imports` of a manifest once what is under `from` is compiled. */
function conditional(imports: NonNullable<Manifest["imports"]>, from: string): Record<string, unknown> {
  const built = (files: Record<string, string>) =>
    Object.fromEntries(Object.entries(files).map(([condition, file]) => [condition, compiled(file, from).default]));
  return Object.fromEntries(Object.entries(imports).map(([name, files]) => [name, built(files)]));
}

/** What `file`, TypeScript under `from`, is once compiled. */
function compiled(file: string, from: string): { types: string; default: string } {
  const made = file.replace(`./${from}/`, "./dist/").replace(/\.ts$/, "");
  return { types: `${made}.d.ts`, default: `${made}.js` };
}

/** Stages the package of the native half that `built` names, and names it. */
function platform(client: Manifest, version: string, built: RegExpExecArray): string {
  const [file, os = "", cpu = "", abi] = built;
  const target = [os, cpu, abi].filter((part) => part !== undefined).join("-");
  const libc = abi === undefined ? undefined : LIBC[abi];
  const directory = staged({
    name: `${client.name}-${target}`,
    version,
    description: `The native half of ${client.name} for ${target}`,
    license: client["license"],
    private: client["private"],
    repository: client["repository"],
    engines: client["engines"],
    main: file,
    files: [file, LINKED, ...LICENSES],
    os: [os],
    cpu: [cpu],
    ...(libc === undefined ? {} : { libc: [libc] }),
  });
  cpSync(join(NATIVE, file), join(directory, file));
  cpSync(join(NATIVE, LINKED), join(directory, LINKED));
  return `${client.name}-${target}`;
}
