// node:fs for an Oleaph app: the files `oleaph-js build --files` bundled,
// read only. The app has no disk of its own: what it reads lies in its
// code, the same on every replica, at the path it had under the directory
// the build ran in, as the working directory is the root. Writing is
// refused as on a read-only file system; an app keeps what it writes in
// its space.
"use strict";

const path = require("path");
const { Buffer } = require("buffer");
const { Readable } = require("stream");

/** What `oleaph-js build` bundled: [path, modified (ms), base64] each. */
const BUNDLED = require("./files.cjs");

const constants = Object.freeze({
  F_OK: 0,
  R_OK: 4,
  W_OK: 2,
  X_OK: 1,
  O_RDONLY: 0,
  S_IFMT: 0o170000,
  S_IFREG: 0o100000,
  S_IFDIR: 0o040000,
});

/** A file: its bytes, decoded when first read. */
class File {
  #base64;
  #bytes;

  constructor(modified, base64) {
    this.modified = modified;
    this.#base64 = base64;
    this.size = Buffer.byteLength(base64, "base64");
  }

  get bytes() {
    if (this.#bytes === undefined) {
      this.#bytes = Buffer.from(this.#base64, "base64");
    }
    return this.#bytes;
  }
}

/** A directory: the names it holds. */
class Directory {
  constructor(modified) {
    this.modified = modified;
    this.names = new Set();
  }
}

/** Every entry by its absolute path, with the directories that hold files. */
const entries = new Map([["/", new Directory(0)]]);
for (const [at, modified, base64] of BUNDLED) {
  entries.set(at, new File(modified, base64));
  let child = at;
  for (let parent = path.posix.dirname(at); ; parent = path.posix.dirname(parent)) {
    let directory = entries.get(parent);
    if (directory === undefined) {
      directory = new Directory(modified);
      entries.set(parent, directory);
    }
    directory.modified = Math.max(directory.modified, modified);
    directory.names.add(path.posix.basename(child));
    if (parent === "/") break;
    child = parent;
  }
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
  ENOENT: "no such file or directory",
  ENOTDIR: "not a directory",
  EISDIR: "illegal operation on a directory",
  EROFS: "read-only file system",
  EINVAL: "invalid argument",
};

const ERRNOS = { ENOENT: -2, ENOTDIR: -20, EISDIR: -21, EROFS: -30, EINVAL: -22 };

/** An error as Node's fs throws it, which middleware tells apart by `code`. */
function failure(code, syscall, at) {
  const error = new Error(`${code}: ${MESSAGES[code]}, ${syscall} '${at}'`);
  error.code = code;
  error.errno = ERRNOS[code];
  error.syscall = syscall;
  error.path = at;
  return error;
}

/** The entry at `name`, or the error a lookup by `syscall` fails with. */
function found(name, syscall) {
  const at = resolved(name);
  const entry = entries.get(at);
  if (entry !== undefined) return { at, entry };
  let parent = path.posix.dirname(at);
  while (parent !== "/" && !entries.has(parent)) {
    parent = path.posix.dirname(parent);
  }
  const code = entries.get(parent) instanceof File ? "ENOTDIR" : "ENOENT";
  throw failure(code, syscall, at);
}

/** The file at `name`, which a directory is not. */
function file(name, syscall) {
  const { at, entry } = found(name, syscall);
  if (entry instanceof Directory) throw failure("EISDIR", syscall, at);
  return entry;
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
  const names = [...entry.names].sort();
  if (options?.withFileTypes) {
    return names.map((child) => new Dirent(child, at, entries.get(path.posix.join(at, child))));
  }
  return names;
}

function accessSync(name, mode = constants.F_OK) {
  const { at } = found(name, "access");
  if ((mode & constants.W_OK) !== 0) throw failure("EROFS", "access", at);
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

/** A call that refuses to write, as a read-only file system does. */
function refusing(syscall) {
  return (name) => {
    throw failure("EROFS", syscall, typeof name === "number" ? "" : resolved(name));
  };
}

const writes = {
  appendFile: "open",
  chmod: "chmod",
  chown: "chown",
  copyFile: "copyfile",
  cp: "cp",
  link: "link",
  mkdir: "mkdir",
  mkdtemp: "mkdtemp",
  rename: "rename",
  rm: "rm",
  rmdir: "rmdir",
  symlink: "symlink",
  truncate: "open",
  unlink: "unlink",
  utimes: "utime",
  writeFile: "open",
};

/** The synchronous calls: Node's names, ending in `Sync`. */
const sync = {
  statSync,
  lstatSync: statSync,
  readFileSync,
  readdirSync,
  accessSync,
  existsSync,
  realpathSync,
};
for (const [name, syscall] of Object.entries(writes)) {
  sync[`${name}Sync`] = refusing(syscall);
}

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

const fs = {
  ...sync,
  ...callbacks,
  exists,
  createReadStream,
  createWriteStream: refusing("open"),
  promises,
  constants,
  Stats,
  Dirent,
};

module.exports = fs;
