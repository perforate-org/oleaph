import assert from "node:assert/strict";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { after, before, test } from "node:test";

import { Batch, connect, defineMap, generateKey, type OleaphError, type Space, t } from "../ts/http/index.ts";
import { Committee } from "./committee.ts";
import { Node, secretOf } from "./node.ts";

const notes = defineMap("notes", t.text, t.text);

/** What a node in between does to the answers of a request. */
type Meddling = (answers: Uint8Array) => Uint8Array;

/** A node in between that cannot be trusted. */
class Meddler {
  readonly #server: Server;
  meddle: Meddling = (answers) => answers;
  /** What was posted and answered last. */
  seen: { readonly asked: Uint8Array; readonly answers: Uint8Array } | undefined;

  constructor(origin: string) {
    this.#server = createServer(async (request, response) => {
      const asked = Buffer.concat(await Array.fromAsync(request));
      const { method = "GET", headers, url } = request;
      const init = { method, headers: { "content-type": headers["content-type"] ?? "" }, body: asked };
      const came = await fetch(new URL(url ?? "", origin), init);
      const answers = new Uint8Array(await came.arrayBuffer());
      const changed = this.meddle(answers);
      this.seen = { asked, answers };
      response.writeHead(came.status, { "content-type": came.headers.get("content-type") ?? "" });
      response.end(changed);
    });
  }

  async listening(): Promise<string> {
    await new Promise<void>((resolve) => this.#server.listen(0, "127.0.0.1", resolve));
    return `http://127.0.0.1:${(this.#server.address() as AddressInfo).port}`;
  }

  close(): void {
    this.#server.closeAllConnections();
    this.#server.close();
  }
}

let committee: Committee;

before(async () => {
  committee = await Committee.start();
});

after(async () => {
  await committee?.[Symbol.asyncDispose]();
});

const failing = (code: string, saying = /./) => (error: unknown) => {
  const { code: failed, message } = error as OleaphError;
  assert.equal(failed, code, message);
  assert.match(message, saying);
  return true;
};

async function joined(origin: string, key = committee.key): Promise<Space> {
  const cluster = await connect(`${origin}/ledger`, { key, charters: [committee.charter] });
  return cluster.space();
}

test("a committee is asked through any of its nodes", async () => {
  const [first, second] = await Promise.all([1, 2].map((id) => joined(committee.origin(id))));
  await first!.write(new Batch().put(notes, "a", "1").put(notes, "b", "2"));
  assert.deepEqual(await second!.getMany(notes, ["a", "b", "c"]), ["1", "2", undefined]);
  await first!.put(notes, "a", "3", { expiresIn: 60_000 });
  const held = await first!.getWithExpiry(notes, "a");
  const left = held?.expiresIn ?? 0;
  assert.ok(held?.value === "3" && left > 30_000 && left <= 60_000, `${left} ms are left`);
});

test("a node in between changes nothing that is believed", async () => {
  const meddler = new Meddler(committee.origin(1));
  const db = await joined(await meddler.listening());
  await db.put(notes, "held", "1");
  const old = meddler.seen!;
  const meddlings: Record<string, Meddling> = {
    "another byte near the end": (answers) => {
      const changed = answers.slice();
      changed[changed.length - 1]! ^= 1;
      return changed;
    },
    "old answers": () => old.answers,
    "nothing": () => new Uint8Array(),
  };
  for (const [what, meddle] of Object.entries(meddlings)) {
    meddler.meddle = meddle;
    await assert.rejects(db.get(notes, "held"), failing("unavailable"), what);
  }
  meddler.meddle = (answers) => answers;
  assert.equal(await db.get(notes, "held"), "1", "and is no worse for it");

  // What is posted once more does nothing once more.
  await db.put(notes, "twice", "1");
  const posted = meddler.seen!.asked;
  await db.put(notes, "twice", "2");
  const headers = { "content-type": "application/x-oleaph" };
  const body = posted as Uint8Array<ArrayBuffer>;
  const again = await fetch(`${committee.origin(2)}/_db/_/letters`, { method: "POST", headers, body });
  assert.equal(again.status, 200);
  await again.arrayBuffer();
  assert.equal(await db.get(notes, "twice"), "2");
  meddler.close();
});

test("only a client of the node has letters passed on", async () => {
  const stranger = await joined(committee.origin(1), generateKey().key);
  await assert.rejects(stranger.get(notes, "a"), failing("unauthenticated"));

  const headers = { "content-type": "application/x-oleaph" };
  const url = `${committee.origin(1)}/_db/_/letters`;
  const junk = await fetch(url, { method: "POST", headers, body: "junk" });
  assert.equal(junk.status, 400);
});

test("a node that does not know the committee says so", async () => {
  const node = await Node.start();
  const cluster = await connect(node.origin, { key: secretOf(node.client), charters: [committee.charter] });
  const db = await cluster.space("ledger");
  await assert.rejects(db.get(notes, "a"), failing("unavailable"));
  await node[Symbol.asyncDispose]();
});

test("it goes on without a member that is silent", async () => {
  const db = await joined(committee.origin(1));
  await db.put(notes, "before", "1");
  committee.silence(3);
  await db.put(notes, "after", "1");
  assert.deepEqual(await db.getMany(notes, ["before", "after"]), ["1", "1"]);
});
