import assert from "node:assert/strict";
import { connect as dial, createServer, type Server, type Socket } from "node:net";
import { after, afterEach, before, test } from "node:test";

import {
  Batch,
  type Cluster,
  connect,
  type ConnectOptions,
  defineMap,
  generateKey,
  type OleaphError,
  principalOf,
  publicKey,
  type Space,
  t,
} from "../ts/http/index.ts";
import * as native from "../ts/index.ts";
import { Node, secretOf } from "./node.ts";

const notes = defineMap("notes", t.text, t.text);

/** What is between a program and a node, and cuts their connections. */
class Between {
  readonly #server: Server;
  readonly #sockets = new Set<Socket>();
  /** Whether connections are cut instead of passing on what the node answers. */
  deaf = false;
  readonly origin: string;

  private constructor(server: Server, port: number) {
    this.#server = server;
    this.origin = `http://127.0.0.1:${port}`;
  }

  static async to(origin: string): Promise<Between> {
    const server = createServer();
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const between = new Between(server, (server.address() as { port: number }).port);
    server.on("connection", (near) => between.#join(near, Number(new URL(origin).port)));
    return between;
  }

  #join(near: Socket, port: number): void {
    const far = dial(port, "127.0.0.1");
    for (const [one, other] of [[near, far], [far, near]] as const) {
      this.#sockets.add(one);
      one.on("error", () => {});
      one.on("close", () => {
        this.#sockets.delete(one);
        other.destroy();
      });
    }
    near.on("data", (asked) => far.write(asked));
    far.on("data", (told) => (this.deaf ? this.cut() : near.write(told)));
  }

  /** Cuts the connections there are. */
  cut(): void {
    this.#sockets.forEach((socket) => socket.destroy());
  }

  close(): void {
    this.cut();
    this.#server.close();
  }
}

let node: Node;
let between: Between;
let key: string;
let cluster: Cluster;
let db: Space;

before(async () => {
  node = await Node.start();
  between = await Between.to(node.origin);
  key = secretOf(node.client);
  cluster = await connect(between.origin, { key });
  db = await cluster.space();
});

after(async () => {
  cluster?.close();
  between?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: string, saying = /./) => (error: unknown) => {
  const { code: failed, message } = error as OleaphError;
  assert.equal(failed, code, message);
  assert.match(message, saying);
  return true;
};

const real = globalThis.fetch;
afterEach(() => {
  between.deaf = false;
  globalThis.fetch = real;
});

/** The headers of the requests that `work` makes, each as `change` has it. */
async function requests(
  work: () => Promise<unknown>,
  change: (headers: Headers, nth: number) => void = () => {},
): Promise<Headers[]> {
  const made: Headers[] = [];
  globalThis.fetch = (url, init) => {
    const headers = new Headers(init?.headers);
    made.push(new Headers(headers));
    change(headers, made.length);
    return real(url, { ...init, headers });
  };
  await work();
  return made;
}

test("a client shows its grant once, and again to a node that did not see it", async () => {
  const other = await connect(node.origin, { key });
  const space = await other.space();
  const [first, ...more] = await requests(async () => {
    await space.put(notes, "a", "1");
    await space.get(notes, "a");
  });
  assert.ok(first?.has("oleaph-grant"));
  assert.deepEqual(more.map((headers) => headers.has("oleaph-grant")), [false]);

  const strange = await requests(
    () => space.get(notes, "a"),
    (headers, nth) => {
      if (nth === 1) headers.set("authorization", "Bearer AAAA");
    },
  );
  assert.deepEqual(strange.map((headers) => headers.has("oleaph-grant")), [false, true]);
});

test("a key is known by the same public half, and a user by the same principal", () => {
  const made = generateKey();
  assert.equal(native.publicKey({ key: made.key }), made.publicKey);
  assert.equal(publicKey({ key }), native.publicKey({ key }));
  assert.equal(principalOf("alice"), native.principalOf("alice"));
});

test("only those are let in whom the node knows", async () => {
  const other = await connect(node.origin, { key: generateKey().key });
  const space = await other.space();
  await assert.rejects(space.get(notes, "a"), failing("unauthenticated", /--client/));
  await assert.rejects(space.transact((tx) => tx.get(notes, "a")), failing("unauthenticated"));
  await assert.rejects(Array.fromAsync(space.stream.gql("RETURN 1 AS one")), failing("unauthenticated"));
  await assert.rejects(Array.fromAsync(space.live.get(notes, "a")), failing("unauthenticated"));
});

test("what cannot be joined says why", async () => {
  const joining = (url: string, options: ConnectOptions = { key }) => connect(url, options);
  await assert.rejects(joining("oleaph://x@127.0.0.1:1"), failing("invalid-argument", /@oleaph\/client/));
  await assert.rejects(joining("http://db.example.com"), failing("invalid-argument", /https/));
  await assert.rejects(joining(node.origin, {}), failing("invalid-argument", /no key/));
  await assert.rejects(joining(node.origin, { key: "secret" }), failing("invalid-argument", /hex digits/));
  await assert.rejects(cluster.space("a/b"), failing("invalid-argument"));
  const none = await cluster.space("none");
  await assert.rejects(none.get(notes, "a"), failing("space-not-found"));
});

test("a Byzantine fault tolerant space takes no node's word", async () => {
  const ledger = await cluster.space("ledger");
  const refused = failing("invalid-argument", /oleaph:\/\//);
  await assert.rejects(ledger.get(notes, "a"), refused);
  await assert.rejects(ledger.transact((tx) => tx.get(notes, "a")), refused);
  await assert.rejects(Array.fromAsync(ledger.live.get(notes, "a")), refused);
});

test("a user sees over HTTP what they were granted", async () => {
  const [alice, bob] = [principalOf("alice"), principalOf("bob")];
  await db.gql("INSERT (:Post {title: 'plans', owner: $alice})", { alice });
  await db.gql("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) WHERE p.owner = MSG_CALLER() TO PUBLIC");
  await db.gql("GRANT READ ON GRAPH CURRENT_GRAPH NODES Post {title} TO PUBLIC");
  const titles = "MATCH (p:Post) RETURN p.title AS title";
  assert.throws(() => db.forUser("alice"), failing("invalid-argument"));
  for (const [user, seen] of [[alice, 1], [bob, 0], [null, 0]] as const) {
    const theirs = db.forUser(user);
    assert.equal((await theirs.gql(titles)).rows.length, seen);
    assert.equal((await theirs.graph.snapshot().gql(titles)).rows.length, seen);
    assert.equal((await Array.fromAsync(theirs.stream.gql(titles))).length, seen);
    for await (const { rows } of theirs.live.gql(titles)) {
      assert.equal(rows.length, seen);
      break;
    }
  }
});

test("what is read often is read each time", async () => {
  await db.put(notes, "often", "1");
  assert.equal(await db.cached.get(notes, "often"), "1");
  await db.put(notes, "often", "2");
  assert.deepEqual(await db.cached.getMany(notes, ["often", "never"]), ["2", undefined]);
});

test("a loop goes on over another connection, and tells no answer twice", async () => {
  await db.put(notes, "live", "1");
  const told: Array<string | undefined> = [];
  for await (const note of db.live.get(notes, "live")) {
    told.push(note);
    if (note === "3") break;
    if (note === "1") between.cut();
    // Once as it was, so that telling it again would show.
    await db.get(notes, "live");
    await db.put(notes, "live", String(Number(note) + 1));
  }
  assert.deepEqual(told, ["1", "2", "3"]);
});

test("a read is asked again, and a write whose answer was lost may have been made", async () => {
  await db.put(notes, "lost", "before");
  let tried = 0;
  const reads = await requests(async () => {
    assert.equal(await db.get(notes, "lost"), "before");
  }, () => {
    tried += 1;
    if (tried === 1) throw new TypeError("fetch failed");
  });
  assert.equal(reads.length, 2);

  between.deaf = true;
  await assert.rejects(db.put(notes, "lost", "after"), failing("unknown-result"));
  await assert.rejects(db.write(new Batch().put(notes, "x", "y")), failing("unknown-result"));
  await assert.rejects(db.get(notes, "lost"), failing("unavailable"));
  between.deaf = false;
  assert.equal(await db.get(notes, "lost"), "after");
});

test("a transaction whose connection ends fails, and as unknown once it commits", async () => {
  const cutting = db.transact(async (tx) => {
    await tx.get(notes, "lost");
    between.cut();
    await tx.get(notes, "other");
  });
  await assert.rejects(cutting, failing("unavailable"));
  const committing = db.transact(async (tx) => {
    await tx.get(notes, "lost");
    tx.put(notes, "lost", "committed");
    between.deaf = true;
  });
  await assert.rejects(committing, failing("unknown-result"));
});

test("a server that is no node of Oleaph's says so", async () => {
  const other = await connect("http://127.0.0.1:1", { key });
  const space = await other.space();
  await assert.rejects(space.get(notes, "a"), failing("unavailable"));
  globalThis.fetch = async () => new Response("<html>", { status: 404 });
  await assert.rejects(space.put(notes, "a", "b"), failing("unavailable", /--client/));
  globalThis.fetch = async () => new Response("<html>", { status: 502 });
  await assert.rejects(space.put(notes, "a", "b"), failing("unknown-result", /502/));
});

test("nothing is asked once the cluster is closed", async () => {
  const brief = await connect(node.origin, { key });
  const space = await brief.space();
  brief.close();
  await assert.rejects(space.get(notes, "a"), failing("closed"));
  assert.throws(() => space.graph.snapshot(), failing("closed"));
  await assert.rejects(space.transact((tx) => tx.get(notes, "a")), failing("closed"));
  await assert.rejects(brief.space(), failing("closed"));
});
