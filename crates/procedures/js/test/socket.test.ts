// WebSockets' events, and what `sockets` answers them with.

import assert from "node:assert/strict";
import { test } from "node:test";

import { CONNECTION_ID, EVENTS, Malformed, decode, encode, sockets, type Event } from "../src/socket.ts";

const utf8 = new TextEncoder();
const text = new TextDecoder();

test("events read back as written", () => {
  const events: Event[] = [
    { type: "OPEN" },
    { type: "TEXT", content: utf8.encode("hello") },
    { type: "BINARY", content: new Uint8Array([0, 13, 10]) },
    { type: "CLOSE", content: new Uint8Array([3, 232, ...utf8.encode("bye")]) },
    { type: "CLOSE", content: new Uint8Array() },
    { type: "DISCONNECT" },
  ];
  const body = encode(events);
  assert.equal(text.decode(body.subarray(0, 21)), "OPEN\r\nTEXT 5\r\nhello\r\n");
  assert.deepEqual(decode(body), events);
  for (const malformed of ["TEXT\r\n", "TEXT 5\r\nhi\r\n", "TEXT zz\r\nhi\r\n", "NOPE\r\n", "OPEN"]) {
    assert.throws(() => decode(utf8.encode(malformed)), Malformed, malformed);
  }
});

function asked(events: Event[], headers: Record<string, string> = {}): Request {
  return new Request("http://localhost/room", {
    method: "POST",
    headers: { "content-type": EVENTS, [CONNECTION_ID]: "c1", ...headers },
    body: encode(events),
  });
}

async function said(response: Response): Promise<string[]> {
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("content-type"), EVENTS);
  assert.equal(response.headers.get("sec-websocket-extensions"), "grip");
  return decode(new Uint8Array(await response.arrayBuffer())).map((event) =>
    event.type === "CLOSE"
      ? `CLOSE ${(event.content[0]! << 8) | event.content[1]!} ${text.decode(event.content.subarray(2))}`
      : "content" in event
        ? `${event.type} ${text.decode(event.content)}`
        : event.type,
  );
}

const room = sockets({
  open(socket, request) {
    if (request.headers.get("x-refuse") !== null) return false;
    socket.subscribe("room");
    socket.send(`welcome ${socket.id}`);
  },
  message(socket, message) {
    if (message === "leave") return socket.unsubscribe("room");
    if (message === "bye") return socket.close(1000, "bye");
    if (typeof message === "string") return socket.publish("room", message.toUpperCase());
    socket.publish("room", message);
    socket.send(message);
  },
  close(socket, code, reason) {
    socket.publish("room", `${socket.id} left: ${code} ${reason}`);
  },
});

test("opening a connection subscribes and welcomes it, or refuses it", async () => {
  assert.deepEqual(await said(await room(asked([{ type: "OPEN" }]))), [
    "OPEN",
    'TEXT c:{"type":"subscribe","channel":"room"}',
    "TEXT m:welcome c1",
  ]);
  assert.equal((await room(asked([{ type: "OPEN" }], { "x-refuse": "yes" }))).status, 403);
  const plain = new Request("http://localhost/room", { method: "POST", body: "hi" });
  assert.equal((await room(plain)).status, 400, "not events");
});

test("messages are answered with what the handler says", async () => {
  assert.deepEqual(await said(await room(asked([{ type: "TEXT", content: utf8.encode("hi") }]))), [
    'TEXT c:{"type":"publish","channel":"room","content":"HI"}',
  ]);
  assert.deepEqual(await said(await room(asked([{ type: "BINARY", content: utf8.encode("hi") }]))), [
    'TEXT c:{"type":"publish","channel":"room","content-bin":"aGk="}',
    "BINARY hi",
  ]);
  assert.deepEqual(await said(await room(asked([{ type: "TEXT", content: utf8.encode("leave") }]))), [
    'TEXT c:{"type":"unsubscribe","channel":"room"}',
  ]);
  assert.deepEqual(await said(await room(asked([{ type: "TEXT", content: utf8.encode("bye") }]))), [
    "CLOSE 1000 bye",
  ]);
});

test("a close is told to the handler and answered with a close", async () => {
  const close = new Uint8Array([3, 233, ...utf8.encode("away")]);
  assert.deepEqual(await said(await room(asked([{ type: "CLOSE", content: close }]))), [
    'TEXT c:{"type":"publish","channel":"room","content":"c1 left: 1001 away"}',
    "CLOSE 1001 away",
  ]);
  assert.deepEqual(await said(await room(asked([{ type: "DISCONNECT" }]))), [
    'TEXT c:{"type":"publish","channel":"room","content":"c1 left: 1006 "}',
  ]);
});
