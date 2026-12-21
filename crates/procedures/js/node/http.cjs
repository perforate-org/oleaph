// node:http for an Oleaph app. A call brings a request and takes back a
// response: here they are Node's IncomingMessage and ServerResponse, so a
// Node handler (Express, Connect, a bare `(req, res)`) answers it. There is
// no socket to listen on: `server.listen()` names the handler Oleaph calls.
"use strict";

const EventEmitter = require("events");
const { Readable, Writable } = require("stream");
const { Buffer } = require("buffer");

const STATUS_CODES = {
  100: "Continue",
  101: "Switching Protocols",
  200: "OK",
  201: "Created",
  202: "Accepted",
  204: "No Content",
  206: "Partial Content",
  301: "Moved Permanently",
  302: "Found",
  303: "See Other",
  304: "Not Modified",
  307: "Temporary Redirect",
  308: "Permanent Redirect",
  400: "Bad Request",
  401: "Unauthorized",
  403: "Forbidden",
  404: "Not Found",
  405: "Method Not Allowed",
  406: "Not Acceptable",
  409: "Conflict",
  410: "Gone",
  411: "Length Required",
  412: "Precondition Failed",
  413: "Payload Too Large",
  415: "Unsupported Media Type",
  416: "Range Not Satisfiable",
  422: "Unprocessable Entity",
  429: "Too Many Requests",
  500: "Internal Server Error",
  501: "Not Implemented",
  502: "Bad Gateway",
  503: "Service Unavailable",
  504: "Gateway Timeout",
};

const METHODS = ["DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT", "QUERY"];

/** Statuses whose response has no body. */
const BODILESS = new Set([204, 304]);

/** No socket carries a call: this stands for one where middleware asks. */
class Socket extends EventEmitter {
  constructor(encrypted) {
    super();
    this.readable = true;
    this.writable = true;
    this.encrypted = encrypted;
    this.remoteAddress = undefined;
  }
  setTimeout() {
    return this;
  }
  destroy() {
    return this;
  }
}

class IncomingMessage extends Readable {
  constructor(socket) {
    super();
    this.socket = socket;
    this.connection = socket;
    this.httpVersion = "1.1";
    this.httpVersionMajor = 1;
    this.httpVersionMinor = 1;
    this.method = "GET";
    this.url = "/";
    this.headers = {};
    this.rawHeaders = [];
    this.trailers = {};
    this.rawTrailers = [];
    this.complete = false;
    this.aborted = false;
    this.upgrade = false;
  }
  _read() {}
  setTimeout() {
    return this;
  }
}

class ServerResponse extends Writable {
  #fields = new Map();
  #chunks = [];

  constructor(req) {
    super();
    this.req = req;
    this.socket = req.socket;
    this.connection = req.socket;
    this.statusCode = 200;
    this.statusMessage = undefined;
    this.headersSent = false;
    this.finished = false;
    this.sendDate = false;
  }
  setHeader(name, value) {
    this.#fields.set(String(name).toLowerCase(), [name, value]);
    return this;
  }
  appendHeader(name, value) {
    const had = this.getHeader(name);
    return this.setHeader(name, had === undefined ? value : [had, value].flat());
  }
  getHeader(name) {
    return this.#fields.get(String(name).toLowerCase())?.[1];
  }
  getHeaders() {
    const fields = Object.create(null);
    for (const [key, [, value]] of this.#fields) {
      fields[key] = value;
    }
    return fields;
  }
  getHeaderNames() {
    return [...this.#fields.keys()];
  }
  getRawHeaderNames() {
    return [...this.#fields.values()].map(([name]) => name);
  }
  hasHeader(name) {
    return this.#fields.has(String(name).toLowerCase());
  }
  removeHeader(name) {
    this.#fields.delete(String(name).toLowerCase());
  }
  flushHeaders() {
    this.headersSent = true;
  }
  writeHead(status, message, fields) {
    const named = typeof message === "string";
    const given = named ? fields : message;
    this.statusCode = status;
    if (named) {
      this.statusMessage = message;
    }
    if (Array.isArray(given)) {
      for (let at = 0; at + 1 < given.length; at += 2) {
        this.appendHeader(given[at], given[at + 1]);
      }
    } else if (given !== undefined) {
      for (const [name, value] of Object.entries(given)) {
        this.setHeader(name, value);
      }
    }
    this.headersSent = true;
    return this;
  }
  _write(chunk, encoding, done) {
    this.headersSent = true;
    this.#chunks.push(typeof chunk === "string" ? Buffer.from(chunk, encoding) : chunk);
    done();
  }
  end(chunk, encoding, done) {
    this.headersSent = true;
    this.finished = true;
    return super.end(chunk, encoding, done);
  }
  assignSocket(socket) {
    this.socket = socket;
    this.emit("socket", socket);
  }
  detachSocket() {
    this.socket = null;
  }
  setTimeout() {
    return this;
  }
  /** The fetch Response this response is, once it ends. */
  answered() {
    return new Promise((resolve, reject) => {
      const settle = () => {
        const headers = new Headers();
        for (const [name, value] of this.#fields.values()) {
          for (const one of [value].flat()) {
            headers.append(name, String(one));
          }
        }
        const empty = this.req.method === "HEAD" || BODILESS.has(this.statusCode);
        resolve(
          new Response(empty ? null : Buffer.concat(this.#chunks), {
            status: this.statusCode,
            statusText: this.statusMessage ?? STATUS_CODES[this.statusCode] ?? "",
            headers,
          }),
        );
      };
      if (this.writableFinished) {
        settle();
      } else {
        this.once("finish", settle);
        this.once("error", reject);
      }
    });
  }
}

/** Node's request for a fetch Request, its body read. */
async function incoming(request) {
  const url = new URL(request.url);
  const req = new IncomingMessage(new Socket(url.protocol === "https:"));
  req.method = request.method;
  req.url = url.pathname + url.search;
  for (const [name, value] of request.headers) {
    req.rawHeaders.push(name, value);
    const had = req.headers[name];
    req.headers[name] =
      had === undefined ? value : name === "set-cookie" ? [had, value].flat() : `${had}, ${value}`;
  }
  const body = request.body === null ? null : new Uint8Array(await request.arrayBuffer());
  if (body !== null) {
    // Middleware reads a body only where the headers say there is one.
    if (req.headers["content-length"] === undefined && req.headers["transfer-encoding"] === undefined) {
      req.headers["content-length"] = String(body.length);
      req.rawHeaders.push("content-length", String(body.length));
    }
    if (body.length > 0) {
      req.push(Buffer.from(body.buffer, body.byteOffset, body.length));
    }
  }
  req.push(null);
  req.complete = true;
  return req;
}

/** The server whose handler Oleaph calls, once one listens. */
let listening;

class Server extends EventEmitter {
  constructor(options, handler) {
    super();
    const given = typeof options === "function" ? options : handler;
    if (given !== undefined) {
      this.on("request", given);
    }
    this.listening = false;
  }
  listen(...args) {
    listening = this;
    this.listening = true;
    const done = args.find((arg) => typeof arg === "function");
    if (done !== undefined) {
      queueMicrotask(() => done());
    }
    return this;
  }
  close(done) {
    if (listening === this) {
      listening = undefined;
    }
    this.listening = false;
    if (done !== undefined) {
      queueMicrotask(() => done());
    }
    return this;
  }
  address() {
    return { address: "::", family: "IPv6", port: 0 };
  }
  setTimeout() {
    return this;
  }
}

function createServer(options, handler) {
  return new Server(options, handler);
}

/** Answers `request` with `handler`, a Node `(req, res)` handler. */
async function answer(handler, request) {
  const req = await incoming(request);
  const res = new ServerResponse(req);
  const answered = res.answered();
  handler(req, res);
  return answered;
}

/** Answers `request` with the server that listens, or 404 when none does. */
function served(request) {
  const server = listening;
  if (server === undefined) {
    return Promise.resolve(new Response("no server listens", { status: 404 }));
  }
  return answer((req, res) => server.emit("request", req, res), request);
}

function unavailable(name) {
  return () => {
    throw new Error(`http.${name} is not available in Oleaph apps: send an outcall instead`);
  };
}

class Agent {}

module.exports = {
  STATUS_CODES,
  METHODS,
  IncomingMessage,
  ServerResponse,
  OutgoingMessage: Writable,
  Server,
  Agent,
  globalAgent: new Agent(),
  maxHeaderSize: 16384,
  createServer,
  request: unavailable("request"),
  get: unavailable("get"),
  validateHeaderName() {},
  validateHeaderValue() {},
  // Not Node's: how `@oleaph/app/node` answers a call.
  [Symbol.for("oleaph.served")]: served,
};
