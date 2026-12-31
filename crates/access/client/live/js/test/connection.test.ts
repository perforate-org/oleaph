import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";

import { Connection, type Info, Refused } from "../src/index.ts";

type Message = Record<string, unknown>;

/** A WebSocket whose server the test is. */
class Wire {
  readyState: number = WebSocket.CONNECTING;
  readonly said: Message[] = [];
  onopen: (() => void) | undefined;
  onmessage: ((event: { data: string }) => void) | undefined;
  onclose: (() => void) | undefined;

  send(text: string): void {
    this.said.push(JSON.parse(text) as Message);
  }

  open(): void {
    this.readyState = WebSocket.OPEN;
    this.onopen?.();
  }

  close(): void {
    this.readyState = WebSocket.CLOSED;
    this.onclose?.();
  }

  tell(...messages: Message[]): void {
    for (const message of messages) {
      this.onmessage?.({ data: JSON.stringify(message) });
    }
  }
}

const json = { "content-type": "application/json" };
const answer = (name: string, body: unknown) => ({ name, status: 200, headers: json, body: JSON.stringify(body) });

/** Lets what was promised be done. */
const settled = async () => {
  for (let turn = 0; turn < 8; turn += 1) {
    await Promise.resolve();
  }
};

let wires: Wire[];
const connecting = {
  origin: "https://chat.example.com",
  open: (url: string) => {
    assert.equal(url, "wss://chat.example.com/_live");
    const wire = new Wire();
    wires.push(wire);
    return wire as unknown as WebSocket;
  },
};

/** The connection that was opened last. */
const wire = () => {
  const last = wires.at(-1);
  assert.ok(last);
  return last;
};

beforeEach(() => {
  wires = [];
  mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000_000 });
});

afterEach(() => mock.timers.reset());

test("answers are shown together, once a moment is told", async () => {
  const connection = new Connection(connecting);
  const shown: unknown[] = [];
  connection.live("/rooms/7").subscribe((value) => shown.push(value));
  connection.gql("shop", "MATCH (n) RETURN n", { x: 1 }).subscribe((value) => shown.push(value));
  wire().open();
  await settled();
  assert.deepEqual(wire().said, [
    { follow: "1", path: "/rooms/7" },
    {
      follow: "2",
      path: "/shop/_gql",
      method: "POST",
      headers: json,
      body: '{"query":"MATCH (n) RETURN n","parameters":{"x":1}}',
    },
  ]);
  wire().tell(answer("1", ["hi"]), answer("2", { rows: [] }));
  assert.deepEqual(shown, [], "they may not stand together yet");
  assert.equal(connection.status, "connecting");
  wire().tell({ moment: 5 });
  assert.deepEqual(shown, [["hi"], { rows: [] }]);
  assert.equal(connection.status, "current");
  assert.equal(wires.length, 1, "one connection for all");
});

test("those who want the same share it, and the last to leave ends it", async () => {
  const connection = new Connection(connecting);
  const [one, other]: unknown[][] = [[], []];
  const leave = connection.live("/a").subscribe((value) => one?.push(value));
  wire().open();
  await settled();
  wire().tell(answer("1", 1), { moment: 1 });
  const leaveToo = connection.live({ path: "/a", method: "GET" }).subscribe((value) => other?.push(value));
  await settled();
  assert.deepEqual([one, other], [[1], [1]]);
  assert.equal(wire().said.length, 1);
  const stay = connection.live("/b").subscribe(() => {});
  leave();
  leave();
  await settled();
  wire().tell(answer("1", 2), { moment: 2 });
  assert.deepEqual([one, other], [[1], [1, 2]]);
  leaveToo();
  assert.deepEqual(wire().said.at(-1), { leave: "1" });
  stay();
  assert.equal(wire().readyState, WebSocket.CLOSED, "nothing is followed any more");
  connection.live("/a").subscribe((value) => one?.push(value));
  assert.equal(wires.length, 2);
});

test("a connection that breaks is opened again, and shows only what changed", async () => {
  const connection = new Connection(connecting);
  const [shown, statuses]: [unknown[], string[]] = [[], []];
  connection.watch((status) => statuses.push(status));
  connection.live("/a").subscribe((value) => shown.push(value));
  wire().open();
  await settled();
  wire().tell(answer("1", 1), { moment: 1 });
  wire().close();
  assert.equal(connection.status, "behind");
  for (let tries = 2; tries < 5; tries += 1) {
    mock.timers.tick(1_000);
    assert.equal(wires.length, tries);
    wire().close();
  }
  mock.timers.tick(100);
  assert.equal(wires.length, 4, "each time it waits longer");
  mock.timers.tick(30_000);
  wire().open();
  await settled();
  assert.deepEqual(wire().said, [{ follow: "1", path: "/a" }]);
  wire().tell(answer("1", 1), { moment: 2 });
  assert.deepEqual([shown, connection.status], [[1], "current"]);
  wire().tell(answer("1", 2), { moment: 3 });
  assert.deepEqual(shown, [1, 2]);
  assert.deepEqual(statuses, ["current", "behind", "current"]);
});

test("a server that does not know is not current, and one that is silent is left", async () => {
  const connection = new Connection(connecting);
  connection.live("/a").subscribe(() => {});
  wire().open();
  await settled();
  wire().tell(answer("1", 1), { moment: 1 });
  mock.timers.tick(7_000);
  wire().tell({});
  assert.equal(connection.status, "current");
  mock.timers.tick(7_000);
  assert.equal(connection.status, "behind");
  wire().tell({});
  mock.timers.tick(24_000);
  assert.equal(wires.length, 1, "it is there");
  wire().tell({ moment: 2 });
  assert.equal(connection.status, "current");
  mock.timers.tick(26_000);
  mock.timers.tick(1_000);
  assert.equal(wires.length, 2);
});

test("why there is no answer is told, and the next answer all the same", async () => {
  const connection = new Connection(connecting);
  const told: unknown[] = [];
  const fail = ({ status, message }: Refused) => told.push([status, message]);
  const show = (value: unknown, { status }: Info) => told.push([status, value]);
  connection.live("/a").subscribe(show, fail);
  wire().open();
  await settled();
  const words = { "content-type": "text/plain" };
  wire().tell({ name: "1", status: 404, headers: words, body: "none" }, { moment: 1 });
  wire().tell({ name: "1", status: 200, headers: words, body: "some" }, { moment: 2 });
  wire().tell({ name: "1", status: 200, headers: words, base64: "/w==" }, { moment: 3 });
  wire().tell({ name: "1", status: 200, headers: json, body: "{" }, { moment: 4 });
  wire().tell({ ended: "1", status: 400, why: "it only reads" });
  assert.deepEqual(told, [
    [404, "none"],
    [200, "some"],
    [200, Uint8Array.of(255)],
    [200, "the answer is not the JSON that it says it is"],
    [400, "it only reads"],
  ]);
});

test("a request is signed again before its signature expires, and after", async () => {
  let signed = 0;
  const by = {
    async request(input: string | URL, init?: RequestInit) {
      signed += 1;
      const headers = new Headers(init?.headers);
      headers.set("oleaph-expiry", String(Date.now() + 150_000));
      headers.set("oleaph-signature", String(signed));
      return new Request(input, { ...init, headers });
    },
  };
  const connection = new Connection({ ...connecting, by });
  const shown: unknown[] = [];
  connection.live("/a?b=c").subscribe((value) => shown.push(value));
  wire().open();
  const signature = () => (wire().said.at(-1)?.["headers"] as Record<string, string>)["oleaph-signature"];
  await settled();
  assert.equal(wire().said.at(-1)?.["path"], "/a?b=c");
  assert.equal(signature(), "1");
  wire().tell(answer("1", 1), { moment: 1 });
  for (let passed = 0; passed < 89; passed += 1) {
    mock.timers.tick(1_000);
    wire().tell({ moment: passed });
  }
  assert.equal(signed, 1);
  mock.timers.tick(1_000);
  await settled();
  assert.equal(signature(), "2");
  wire().tell({ ended: "1", status: 401, why: "the signature expired" });
  await settled();
  assert.equal(signature(), "3", "as after the device slept");
  wire().tell(answer("1", 1), { moment: 100 });
  assert.deepEqual(shown, [1]);
});
