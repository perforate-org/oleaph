// node:fs for an Oleaph app. The app has no disk of its own: it reads the
// files `oleaph-js build --files` bundled, the same on every replica, at
// the paths they had under the directory the build ran in, as the working
// directory is the root; what it writes lies in its space (node/space.cjs),
// over what was bundled, and is written by the call as its other writes
// are. A call that only reads (a GET, a query) may not write: that fails
// as on a read-only file system.
"use strict";

const path = require("path");
const { Buffer } = require("buffer");
const { Readable, Writable } = require("stream");

/** What `oleaph-js build` bundled: [path, modified (ms), base64] each. */
const BUNDLED = require("./files.cjs");
const space = require("./space.cjs");

const constants = Object.freeze({
  F_OK: 0,
  R_OK: 4,
  W_OK: 2,
  X_OK: 1,
  O_RDONLY: 0,
  S_IFMT: 0o170000,
  S_IFREG: 0o100000,
  S_IFDIR: 0o040000,
  COPYFILE_EXCL: 1,
});

/** A file: its bytes, and when they were written. */
class File {
  #base64;
  #bytes;

  constructor(modified, held) {
    this.modified = modified;
    if (typeof held === "string") {
      this.#base64 = held;
      this.size = Buffer.byteLength(held, "base64");
    } else {
      this.#bytes = held;
      this.size = held.length;
    }
  }

  /** Its bytes, decoded from what was bundled when first read. */
  get bytes() {
    if (this.#bytes === undefined) {
      this.#bytes = Buffer.from(this.#base64, "base64");
    }
    return this.#bytes;
  }
}

/** A directory, and the names it was bundled with. */
class Directory {
  constructor(modified) {
    this.modified = modified;
    this.names = new Set();
  }
}

/** What was bundled, by absolute path, with the directories that hold it. */
const bundled = new Map([["/", new Directory(0)]]);
for (const [at, modified, base64] of BUNDLED) {
  bundled.set(at, new File(modified, base64));
  let child = at;
  for (let parent = path.posix.dirname(at); ; parent = path.posix.dirname(parent)) {
    let directory = bundled.get(parent);
    if (directory === undefined) {
      directory = new Directory(modified);
      bundled.set(parent, directory);
    }
    directory.modified = Math.max(directory.modified, modified);
    directory.names.add(path.posix.basename(child));
    if (parent === "/") break;
    child = parent;
  }
}

/** What a record in the space holds: a file, a directory, or a removal. */
const KIND = Object.freeze({ FILE: 0, DIRECTORY: 1, GONE: 2 });

/** A record's head: its kind, then when it was written (ms, f64). */
const HEAD = 9;

/** The record of `kind`, written at `modified`, holding `bytes`. */
function record(kind, modified, bytes = Buffer.alloc(0)) {
  const out = new Uint8Array(HEAD + bytes.length);
  out[0] = kind;
  new DataView(out.buffer).setFloat64(1, modified, true);
  out.set(bytes, HEAD);
  return out;
}

/** The kind, time and bytes of a record, or none if it is not one. */
function unpacked(raw) {
  if (raw.length < HEAD || raw[0] > KIND.GONE) return undefined;
  const modified = new DataView(raw.buffer, raw.byteOffset, raw.byteLength).getFloat64(1, true);
  return { kind: raw[0], modified, bytes: Buffer.from(raw.buffer, raw.byteOffset + HEAD, raw.length - HEAD) };
}

/** The absolute path `name` names: a string, a Buffer or a file: URL. */
function resolved(name) {
  if (name instanceof URL) {
    if (name.protocol !== "file:") {
      throw failure("EINVAL", "open", String(name));
    }
    return path.posix.resolve("/", decodeURIComponent(name.pathname));
  }
  return path.posix.resolve("/", String(name));
}

const MESSAGES = {
  EEXIST: "file already exists",
  EINVAL: "invalid argument",
  EIO: "i/o error",
  EISDIR: "illegal operation on a directory",
  ENOENT: "no such file or directory",
  ENOSYS: "function not implemented",
  ENOTDIR: "not a directory",
  ENOTEMPTY: "directory not empty",
  EPERM: "operation not permitted",
  EROFS: "read-only file system",
};

const ERRNOS = {
  EEXIST: -17,
  EINVAL: -22,
  EIO: -5,
  EISDIR: -21,
  ENOENT: -2,
  ENOSYS: -38,
  ENOTDIR: -20,
  ENOTEMPTY: -39,
  EPERM: -1,
  EROFS: -30,
};

/** An error as Node's fs throws it, which middleware tells apart by `code`. */
function failure(code, syscall, at) {
  const error = new Error(`${code}: ${MESSAGES[code]}, ${syscall} '${at}'`);
  error.code = code;
  error.errno = ERRNOS[code];
  error.syscall = syscall;
  error.path = at;
  return error;
}

/** The entry at the absolute path `at`: what was written there, else bundled. */
function entryAt(at) {
  if (at === "/") return bundled.get("/");
  const raw = space.read(at);
  if (raw === undefined) return bundled.get(at);
  const held = unpacked(raw);
  if (held === undefined) throw failure("EIO", "read", at);
  switch (held.kind) {
    case KIND.FILE:
      return new File(held.modified, held.bytes);
    case KIND.DIRECTORY:
      return new Directory(held.modified);
    default:
      return undefined;
  }
}

/** The entry at `name`, or the error a lookup by `syscall` fails with. */
function found(name, syscall) {
  const at = resolved(name);
  const entry = entryAt(at);
  if (entry !== undefined) return { at, entry };
  throw failure(missing(at), syscall, at);
}

/** Why nothing lies at `at`: none there, or a file where a directory is. */
function missing(at) {
  for (let parent = path.posix.dirname(at); parent !== "/"; parent = path.posix.dirname(parent)) {
    const entry = entryAt(parent);
    if (entry instanceof File) return "ENOTDIR";
    if (entry !== undefined) return "ENOENT";
  }
  return "ENOENT";
}

/** The file at `name`, which a directory is not. */
function file(name, syscall) {
  const { at, entry } = found(name, syscall);
  if (entry instanceof Directory) throw failure("EISDIR", syscall, at);
  return entry;
}

/** The names the directory at `at` holds, sorted. */
function namesIn(at) {
  const names = new Set(bundled.get(at)?.names);
  const prefix = at === "/" ? "/" : `${at}/`;
  const gone = [];
  for (const [under, raw] of space.under(prefix)) {
    const rest = under.slice(prefix.length);
    const slash = rest.indexOf("/");
    if (slash === -1 && unpacked(raw)?.kind === KIND.GONE) {
      gone.push(rest);
    } else {
      names.add(slash === -1 ? rest : rest.slice(0, slash));
    }
  }
  for (const name of gone) names.delete(name);
  return [...names].sort();
}

/** Runs `write`, failing as a read-only file system where the call may not write. */
function writing(syscall, at, write) {
  try {
    return write();
  } catch (error) {
    if (space.readOnly(error)) throw failure("EROFS", syscall, at);
    throw error;
  }
}

/** Writes `bytes` as the file at `at`, written now. */
function put(syscall, at, bytes) {
  writing(syscall, at, () => space.write(at, record(KIND.FILE, Date.now(), bytes)));
}

/** Removes what lies at `at`, leaving a removal over what was bundled. */
function erase(syscall, at) {
  writing(syscall, at, () => {
    if (bundled.has(at)) {
      space.write(at, record(KIND.GONE, Date.now()));
    } else {
      space.remove(at);
    }
  });
}

/** Fails unless a directory lies where `at` is to be made. */
function parentOf(at, syscall) {
  const parent = path.posix.dirname(at);
  const entry = entryAt(parent);
  if (entry === undefined) throw failure(missing(parent), syscall, at);
  if (entry instanceof File) throw failure("ENOTDIR", syscall, at);
}

class Stats {
  #directory;

  constructor(entry) {
    const directory = entry instanceof Directory;
    this.#directory = directory;
    const time = new Date(entry.modified);
    Object.assign(this, {
      dev: 0,
      ino: 0,
      mode: directory ? constants.S_IFDIR | 0o555 : constants.S_IFREG | 0o444,
      nlink: 1,
      uid: 0,
      gid: 0,
      rdev: 0,
      size: directory ? 0 : entry.size,
      blksize: 4096,
      blocks: directory ? 0 : Math.ceil(entry.size / 512),
      atimeMs: entry.modified,
      mtimeMs: entry.modified,
      ctimeMs: entry.modified,
      birthtimeMs: entry.modified,
      atime: time,
      mtime: time,
      ctime: time,
      birthtime: time,
    });
  }

  isFile() {
    return !this.#directory;
  }

  isDirectory() {
    return this.#directory;
  }

  isSymbolicLink() {
    return false;
  }

  isBlockDevice() {
    return false;
  }

  isCharacterDevice() {
    return false;
  }

  isFIFO() {
    return false;
  }

  isSocket() {
    return false;
  }
}

class Dirent {
  #directory;

  constructor(name, parentPath, entry) {
    this.name = name;
    this.parentPath = parentPath;
    this.path = parentPath;
    this.#directory = entry instanceof Directory;
  }

  isFile() {
    return !this.#directory;
  }

  isDirectory() {
    return this.#directory;
  }

  isSymbolicLink() {
    return false;
  }
}

/** The encoding `options` names, as a string or `{ encoding }`. */
function encodingOf(options) {
  return typeof options === "string" ? options : options?.encoding ?? undefined;
}

/** What is written, as bytes: text in `encoding`, or a view's bytes. */
function bytesOf(data, encoding) {
  if (typeof data === "string") return Buffer.from(data, encoding ?? "utf8");
  if (ArrayBuffer.isView(data)) return Buffer.from(data.buffer, data.byteOffset, data.byteLength);
  throw new TypeError("The data to write must be a string, a Buffer, a TypedArray or a DataView");
}

function statSync(name, options) {
  try {
    return new Stats(found(name, "stat").entry);
  } catch (error) {
    if (options?.throwIfNoEntry === false && error.code === "ENOENT") return undefined;
    throw error;
  }
}

function readFileSync(name, options) {
  const bytes = file(name, "open").bytes;
  const encoding = encodingOf(options);
  return encoding === undefined || encoding === "buffer" ? Buffer.from(bytes) : bytes.toString(encoding);
}

function readdirSync(name, options) {
  const { at, entry } = found(name, "scandir");
  if (entry instanceof File) throw failure("ENOTDIR", "scandir", at);
  const names = namesIn(at);
  if (options?.withFileTypes) {
    return names.map((child) => new Dirent(child, at, entryAt(path.posix.join(at, child))));
  }
  return names;
}

function accessSync(name) {
  found(name, "access");
}

function existsSync(name) {
  try {
    found(name, "access");
    return true;
  } catch {
    return false;
  }
}

function realpathSync(name) {
  return found(name, "realpath").at;
}
realpathSync.native = realpathSync;

function writeFileSync(name, data, options) {
  const at = resolved(name);
  const flag = typeof options === "object" ? options?.flag ?? "w" : "w";
  const entry = entryAt(at);
  if (entry instanceof Directory) throw failure("EISDIR", "open", at);
  if (entry === undefined) parentOf(at, "open");
  else if (flag.includes("x")) throw failure("EEXIST", "open", at);
  const bytes = bytesOf(data, encodingOf(options));
  put("open", at, flag.startsWith("a") && entry !== undefined ? Buffer.concat([entry.bytes, bytes]) : bytes);
}

function appendFileSync(name, data, options) {
  const flag = typeof options === "object" ? options?.flag ?? "a" : "a";
  writeFileSync(name, data, { encoding: encodingOf(options), flag });
}

function copyFileSync(from, to, mode = 0) {
  const bytes = file(from, "copyfile").bytes;
  writeFileSync(to, bytes, { flag: (mode & constants.COPYFILE_EXCL) === 0 ? "w" : "wx" });
}

function truncateSync(name, length = 0) {
  const at = resolved(name);
  const bytes = file(name, "open").bytes;
  const kept = Buffer.alloc(length);
  bytes.copy(kept, 0, 0, Math.min(length, bytes.length));
  put("open", at, kept);
}

function utimesSync(name, accessed, modified) {
  const { at, entry } = found(name, "utime");
  const when = modified instanceof Date ? modified.getTime() : Number(modified) * 1000;
  const kind = entry instanceof Directory ? KIND.DIRECTORY : KIND.FILE;
  const bytes = entry instanceof Directory ? undefined : entry.bytes;
  writing("utime", at, () => space.write(at, record(kind, when, bytes)));
}

function mkdirSync(name, options) {
  const at = resolved(name);
  const recursive = typeof options === "object" && options?.recursive === true;
  const entry = entryAt(at);
  if (entry !== undefined) {
    if (recursive && entry instanceof Directory) return undefined;
    throw failure("EEXIST", "mkdir", at);
  }
  if (!recursive) {
    parentOf(at, "mkdir");
    writing("mkdir", at, () => space.write(at, record(KIND.DIRECTORY, Date.now())));
    return undefined;
  }
  const made = [];
  for (let next = at; entryAt(next) === undefined; next = path.posix.dirname(next)) {
    made.unshift(next);
  }
  if (entryAt(path.posix.dirname(made[0])) instanceof File) throw failure("ENOTDIR", "mkdir", at);
  for (const directory of made) {
    writing("mkdir", directory, () => space.write(directory, record(KIND.DIRECTORY, Date.now())));
  }
  return made[0];
}

function mkdtempSync(prefix) {
  const letters = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
  for (;;) {
    let suffix = "";
    for (let at = 0; at < 6; at += 1) {
      suffix += letters[Math.floor(Math.random() * letters.length)];
    }
    const made = `${prefix}${suffix}`;
    if (!existsSync(made)) {
      mkdirSync(made);
      return made;
    }
  }
}

function unlinkSync(name) {
  const { at, entry } = found(name, "unlink");
  if (entry instanceof Directory) throw failure("EISDIR", "unlink", at);
  erase("unlink", at);
}

function rmdirSync(name) {
  const { at, entry } = found(name, "rmdir");
  if (entry instanceof File) throw failure("ENOTDIR", "rmdir", at);
  if (at === "/") throw failure("EPERM", "rmdir", at);
  if (namesIn(at).length > 0) throw failure("ENOTEMPTY", "rmdir", at);
  erase("rmdir", at);
}

/** Removes what lies at `at` and, for a directory, all it holds. */
function eraseAll(at, entry) {
  if (entry instanceof Directory) {
    for (const child of namesIn(at)) {
      const under = path.posix.join(at, child);
      eraseAll(under, entryAt(under));
    }
  }
  erase("rm", at);
}

function rmSync(name, options) {
  const at = resolved(name);
  const entry = entryAt(at);
  if (entry === undefined) {
    if (options?.force === true) return;
    throw failure(missing(at), "rm", at);
  }
  if (entry instanceof Directory && options?.recursive !== true) throw failure("EISDIR", "rm", at);
  if (at === "/") throw failure("EPERM", "rm", at);
  eraseAll(at, entry);
}

/** Puts what lies at `from` at `to`, for a directory all it holds. */
function moved(from, entry, to) {
  if (entry instanceof Directory) {
    writing("rename", to, () => space.write(to, record(KIND.DIRECTORY, entry.modified)));
    for (const child of namesIn(from)) {
      const under = path.posix.join(from, child);
      moved(under, entryAt(under), path.posix.join(to, child));
    }
  } else {
    writing("rename", to, () => space.write(to, record(KIND.FILE, entry.modified, entry.bytes)));
  }
  erase("rename", from);
}

function renameSync(from, to) {
  const { at, entry } = found(from, "rename");
  const target = resolved(to);
  if (target === at) return;
  if (target.startsWith(`${at}/`)) throw failure("EINVAL", "rename", at);
  const there = entryAt(target);
  if (there === undefined) {
    parentOf(target, "rename");
  } else if (entry instanceof Directory) {
    if (there instanceof File) throw failure("ENOTDIR", "rename", target);
    if (namesIn(target).length > 0) throw failure("ENOTEMPTY", "rename", target);
  } else if (there instanceof Directory) {
    throw failure("EISDIR", "rename", target);
  }
  moved(at, entry, target);
}

/** A call that changes no file here: it only checks that one lies there. */
function noting(syscall) {
  return (name) => {
    found(name, syscall);
  };
}

/** A call there is nothing here for. */
function lacking(syscall) {
  return (name) => {
    throw failure("ENOSYS", syscall, resolved(name));
  };
}

/** The synchronous calls: Node's names, ending in `Sync`. */
const sync = {
  statSync,
  lstatSync: statSync,
  readFileSync,
  readdirSync,
  accessSync,
  existsSync,
  realpathSync,
  writeFileSync,
  appendFileSync,
  copyFileSync,
  truncateSync,
  utimesSync,
  mkdirSync,
  mkdtempSync,
  unlinkSync,
  rmdirSync,
  rmSync,
  renameSync,
  chmodSync: noting("chmod"),
  chownSync: noting("chown"),
  linkSync: lacking("link"),
  symlinkSync: lacking("symlink"),
  cpSync: lacking("cp"),
};

/** `call` with Node's callback last, answered on a later turn. */
function callingBack(call) {
  return (...args) => {
    const callback = args.pop();
    let outcome;
    try {
      outcome = [null, call(...args)];
    } catch (error) {
      outcome = [error];
    }
    queueMicrotask(() => callback(...outcome));
  };
}

/** `call` as a promise. */
function promising(call) {
  return async (...args) => call(...args);
}

const callbacks = {};
const promises = { constants };
for (const [name, call] of Object.entries(sync)) {
  if (name === "existsSync") continue;
  const plain = name.slice(0, -"Sync".length);
  callbacks[plain] = callingBack(call);
  promises[plain] = promising(call);
}

/** `exists` answers with no error, as Node's always did. */
function exists(name, callback) {
  const held = existsSync(name);
  queueMicrotask(() => callback(held));
}

/**
 * A stream of the file's bytes from `start` to `end`, both inclusive, as
 * `send` (under `express.static`) reads a file or a range of it.
 */
function createReadStream(name, options = {}) {
  const settings = typeof options === "string" ? { encoding: options } : options;
  const stream = new Readable({ read() {} });
  stream.path = resolved(name);
  stream.bytesRead = 0;
  stream.close = (callback) => {
    stream.destroy();
    if (callback !== undefined) queueMicrotask(callback);
  };
  if (settings.encoding !== undefined) stream.setEncoding(settings.encoding);
  queueMicrotask(() => {
    let bytes;
    try {
      bytes = file(name, "open").bytes;
    } catch (error) {
      stream.destroy(error);
      return;
    }
    const start = settings.start ?? 0;
    const end = settings.end === undefined ? bytes.length : Math.min(settings.end + 1, bytes.length);
    const part = bytes.subarray(start, Math.max(start, end));
    stream.emit("open", 0);
    stream.emit("ready");
    stream.bytesRead = part.length;
    if (part.length > 0) stream.push(part);
    stream.push(null);
  });
  return stream;
}

/** A stream whose bytes are written as the file once it ends. */
function createWriteStream(name, options = {}) {
  const settings = typeof options === "string" ? { encoding: options } : options;
  const chunks = [];
  const stream = new Writable({
    write(chunk, encoding, done) {
      const bytes = bytesOf(chunk, encoding === "buffer" ? undefined : encoding);
      chunks.push(bytes);
      stream.bytesWritten += bytes.length;
      done();
    },
    final(done) {
      try {
        writeFileSync(name, Buffer.concat(chunks), { flag: settings.flags ?? "w" });
        done();
      } catch (error) {
        done(error);
      }
    },
  });
  stream.path = resolved(name);
  stream.bytesWritten = 0;
  stream.close = (callback) => stream.end(callback);
  if (settings.encoding !== undefined) stream.setDefaultEncoding(settings.encoding);
  return stream;
}

const fs = {
  ...sync,
  ...callbacks,
  exists,
  createReadStream,
  createWriteStream,
  promises,
  constants,
  Stats,
  Dirent,
};

module.exports = fs;
