// node:process for an Oleaph app. The app runs on every replica alike and
// has no process of its own: no arguments, no environment, the working
// directory is the root, and standard output goes to the console.
"use strict";

const EventEmitter = require("events");

const NANOSECONDS = 1_000_000_000n;

function now() {
  return BigInt(Math.round(performance.now() * 1e6));
}

function hrtime(since) {
  const at = now();
  const seconds = Number(at / NANOSECONDS);
  const nanoseconds = Number(at % NANOSECONDS);
  if (since === undefined) {
    return [seconds, nanoseconds];
  }
  const [was, wasNanoseconds] = since;
  return nanoseconds < wasNanoseconds
    ? [seconds - was - 1, nanoseconds + 1e9 - wasNanoseconds]
    : [seconds - was, nanoseconds - wasNanoseconds];
}
hrtime.bigint = now;

function unavailable(name) {
  return () => {
    throw new Error(`process.${name} is not available in Oleaph apps`);
  };
}

function output(fd, write) {
  return {
    fd,
    isTTY: false,
    writable: true,
    write(text) {
      write(String(text).replace(/\n$/, ""));
      return true;
    },
  };
}

const process = new EventEmitter();
Object.assign(process, {
  title: "oleaph",
  platform: "linux",
  arch: "wasm32",
  version: "v24.0.0",
  versions: { node: "24.0.0" },
  release: { name: "node" },
  argv: ["oleaph"],
  argv0: "oleaph",
  execArgv: [],
  execPath: "/",
  env: {},
  pid: 1,
  ppid: 0,
  exitCode: undefined,
  cwd: () => "/",
  umask: () => 0o22,
  uptime: () => 0,
  hrtime,
  memoryUsage: () => ({ rss: 0, heapTotal: 0, heapUsed: 0, external: 0, arrayBuffers: 0 }),
  emitWarning() {},
  nextTick(callback, ...args) {
    queueMicrotask(() => callback(...args));
  },
  stdout: output(1, console.log),
  stderr: output(2, console.error),
  chdir: unavailable("chdir"),
  binding: unavailable("binding"),
  dlopen: unavailable("dlopen"),
  exit: unavailable("exit"),
  kill: unavailable("kill"),
});

module.exports = process;
