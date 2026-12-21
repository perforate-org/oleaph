/**
 * WebSockets of an app's HTTP handler. The node keeps each connection and
 * asks the handler about each thing that happens on it, a `POST` to the
 * path it was opened at whose body lists events
 * (`application/websocket-events`, as Pushpin's WebSocket-over-HTTP);
 * `sockets` reads them and answers with what the handler said, speaking
 * GRIP so that a connection listens and publishes on its app's channels.
 *
 * ```js
 * import { Hono } from "hono";
 * import { sockets } from "@oleaph/app";
 * const room = sockets({
 *   open(socket) {
 *     socket.subscribe("room");
 *     socket.send("welcome");
 *   },
 *   message(socket, said) {
 *     socket.publish("room", said);
 *   },
 * });
 * const app = new Hono();
 * app.post("/room", (c) => room(c.req.raw));
 * ```
 *
 * A message is published at most once, to the connections that listen on
 * its channel then, on every node. A connection keeps nothing between
 * events: keep what it needs in a map, under its `id`.
 */

/** The media type of a body of events. */
export const EVENTS = "application/websocket-events";

/** The header that names a connection, the same in each event of it. */
export const CONNECTION_ID = "connection-id";

/** What happens on a connection, as the handler is told and answers. */
export type Event =
  | { type: "OPEN" }
  | { type: "TEXT"; content: Uint8Array }
  | { type: "BINARY"; content: Uint8Array }
  | { type: "PING"; content: Uint8Array }
  | { type: "PONG"; content: Uint8Array }
  | { type: "CLOSE"; content: Uint8Array }
  | { type: "DISCONNECT" };

/** A body of events that does not read. */
export class Malformed extends Error {}

const utf8 = new TextEncoder();
// The node sends text only in UTF-8, as WebSockets do.
const fromUtf8 = new TextDecoder();
const LINE = utf8.encode("\r\n");

/** `events`, as a body carries them. */
export function encode(events: Event[]): Uint8Array<ArrayBuffer> {
  const parts: Uint8Array[] = [];
  for (const event of events) {
    const content = "content" in event && (event.type !== "CLOSE" || event.content.length > 0)
      ? event.content
      : undefined;
    parts.push(utf8.encode(content === undefined ? event.type : `${event.type} ${content.length.toString(16)}`));
    parts.push(LINE);
    if (content !== undefined) parts.push(content, LINE);
  }
  return concat(parts);
}

/** The events `body` lists. Throws `Malformed` when it lists none well. */
export function decode(body: Uint8Array): Event[] {
  const events: Event[] = [];
  let at = 0;
  while (at < body.length) {
    const end = lineEnd(body, at);
    const head = new TextDecoder().decode(body.subarray(at, end));
    at = end + 2;
    const [type, length] = head.split(" ");
    if (length === undefined) {
      if (type === "OPEN" || type === "DISCONNECT") events.push({ type });
      else if (type === "CLOSE") events.push({ type, content: new Uint8Array() });
      else throw new Malformed(`no content for ${head}`);
      continue;
    }
    if (!/^[0-9a-fA-F]+$/.test(length)) throw new Malformed(`a length that is not hex: ${head}`);
    const size = parseInt(length, 16);
    const content = body.slice(at, at + size);
    if (content.length !== size || body[at + size] !== 13 || body[at + size + 1] !== 10) {
      throw new Malformed(`content cut short: ${head}`);
    }
    at += size + 2;
    if (type === "TEXT" || type === "BINARY" || type === "PING" || type === "PONG" || type === "CLOSE") {
      events.push({ type, content });
    } else {
      throw new Malformed(`no such event: ${head}`);
    }
  }
  return events;
}

/** Where the line that starts at `at` ends, before its `\r\n`. */
function lineEnd(body: Uint8Array, at: number): number {
  for (let index = at; index + 1 < body.length; index += 1) {
    if (body[index] === 13 && body[index + 1] === 10) return index;
  }
  throw new Malformed("a line without its end");
}

function concat(parts: Uint8Array[]): Uint8Array<ArrayBuffer> {
  const whole = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    whole.set(part, at);
    at += part.length;
  }
  return whole;
}

/** A message on a connection: text, or bytes. */
export type Said = string | Uint8Array;

/** One connection, as the handler acts on it for one event. */
export interface Socket {
  /** The connection's name, the same in each of its events. */
  readonly id: string;
  /** Sends the client `message`. */
  send(message: Said): void;
  /** Closes the connection, with `code` and `reason` if given. */
  close(code?: number, reason?: string): void;
  /** Has the connection listen on the app's `channel`. */
  subscribe(channel: string): void;
  /** Has it listen on `channel` no more. */
  unsubscribe(channel: string): void;
  /** Sends `message` to each connection that listens on `channel`. */
  publish(channel: string, message: Said): void;
}

/** What a handler does as things happen on its connections. */
export interface Handlers {
  /**
   * A client asks to open a connection with `request`'s headers: it
   * opens unless this returns `false`.
   */
  open?(socket: Socket, request: Request): void | boolean | Promise<void | boolean>;
  /** The client sent `message`. */
  message?(socket: Socket, message: Said): void | Promise<void>;
  /**
   * The connection ended: the client closed it with `code` and `reason`,
   * or it dropped (`1006`).
   */
  close?(socket: Socket, code: number, reason: string): void | Promise<void>;
}

/** What a socket said to do, in the order it said it. */
class Saying implements Socket {
  readonly events: Event[] = [];
  readonly id: string;

  constructor(id: string) {
    this.id = id;
  }

  send(message: Said): void {
    if (typeof message === "string") this.text(`m:${message}`);
    else this.events.push({ type: "BINARY", content: message });
  }

  close(code = 1000, reason = ""): void {
    const content = new Uint8Array([code >> 8, code & 0xff, ...utf8.encode(reason)]);
    this.events.push({ type: "CLOSE", content });
  }

  subscribe(channel: string): void {
    this.control({ type: "subscribe", channel });
  }

  unsubscribe(channel: string): void {
    this.control({ type: "unsubscribe", channel });
  }

  publish(channel: string, message: Said): void {
    this.control(
      typeof message === "string"
        ? { type: "publish", channel, content: message }
        : { type: "publish", channel, "content-bin": base64(message) },
    );
  }

  private control(control: object): void {
    this.text(`c:${JSON.stringify(control)}`);
  }

  private text(text: string): void {
    this.events.push({ type: "TEXT", content: utf8.encode(text) });
  }
}

function base64(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

/** The code and reason a `CLOSE` event's `content` holds. */
function closing(content: Uint8Array): [number, string] {
  if (content.length < 2) return [1005, ""];
  return [(content[0]! << 8) | content[1]!, new TextDecoder().decode(content.subarray(2))];
}

/**
 * A handler of the events of WebSockets: give it each request the node
 * sends about them, a `POST` of the path they were opened at, and answer
 * with what it returns.
 */
export function sockets(handlers: Handlers): (request: Request) => Promise<Response> {
  return async (request) => {
    const id = request.headers.get(CONNECTION_ID);
    const type = request.headers.get("content-type")?.split(";")[0]?.trim();
    if (id === null || type !== EVENTS) return new Response("not WebSocket events", { status: 400 });
    let events: Event[];
    try {
      events = decode(new Uint8Array(await request.arrayBuffer()));
    } catch (error) {
      return new Response(String(error), { status: 400 });
    }
    const socket = new Saying(id);
    let opening: Event[] = [];
    for (const event of events) {
      switch (event.type) {
        case "OPEN":
          if ((await handlers.open?.(socket, request)) === false) {
            return new Response("refused", { status: 403 });
          }
          opening = [{ type: "OPEN" }];
          break;
        case "TEXT":
          await handlers.message?.(socket, fromUtf8.decode(event.content));
          break;
        case "BINARY":
          await handlers.message?.(socket, event.content);
          break;
        case "CLOSE": {
          const [code, reason] = closing(event.content);
          await handlers.close?.(socket, code, reason);
          // A close answered with a close.
          socket.events.push(event);
          break;
        }
        case "DISCONNECT":
          await handlers.close?.(socket, 1006, "");
          break;
        case "PING":
        case "PONG":
          break;
      }
    }
    return new Response(encode([...opening, ...socket.events]), {
      headers: { "content-type": EVENTS, "sec-websocket-extensions": "grip" },
    });
  };
}
