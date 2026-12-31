import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { Batch, type Cluster, connect, defineMap, type Space, t, type Transaction } from "../ts/index.ts";
import { Node } from "./node.ts";

// The first and the last of these lie on two shards of `default`.
const accounts = defineMap("accounts", t.text, t.i64);
const bookings = defineMap("bookings", t.tuple(t.text, t.text), t.bool);
const vaults = defineMap("vaults", t.text, t.i64);

let node: Node;
let cluster: Cluster;
let plain: Space;
let ledger: Space;

before(async () => {
  node = await Node.start();
  await node.ask("split m", "ok: s1");
  cluster = await connect(node.url, { keyDir: node.client, charters: [node.charter] });
  [plain, ledger] = await Promise.all([cluster.space(), cluster.space("ledger")]);
});

after(async () => {
  cluster?.close();
  await node?.[Symbol.asyncDispose]();
});

for (const kind of ["plain", "ledger"] as const) {
  const db = () => (kind === "plain" ? plain : ledger);

  test(`${kind}: transfers made at once lose nothing`, async () => {
    await db().put(accounts, "alice", 100n);
    const pay = async (tx: Transaction) => {
      const [from = 0n, to = 0n] = await Promise.all([
        tx.get(accounts, "alice"),
        tx.get(vaults, "bob"),
      ]);
      tx.put(accounts, "alice", from - 10n);
      tx.put(vaults, "bob", to + 10n);
      return to + 10n;
    };
    const paid = await Promise.all(Array.from({ length: 5 }, () => db().transact(pay)));
    assert.deepEqual(paid.sort(), [10n, 20n, 30n, 40n, 50n]);
    assert.equal(await db().get(accounts, "alice"), 50n);
    assert.equal(await db().get(vaults, "bob"), 50n);
  });

  test(`${kind}: it reads what it wrote, and others do once it returned`, async () => {
    await db().put(accounts, "carol", 1n);
    await db().transact(async (tx) => {
      const before = tx.getMany(accounts, ["carol", "dave"]);
      tx.put(accounts, "dave", 2n);
      tx.delete(accounts, "carol");
      assert.deepEqual(await before, [1n, undefined], "asked before it wrote");
      assert.deepEqual(await tx.getMany(accounts, ["dave", "carol"]), [2n, undefined]);
      const last = { gte: "carol", lte: "dave", reverse: true, limit: 1 };
      assert.deepEqual(await tx.range(accounts, last), [["dave", 2n]]);
      assert.deepEqual(await tx.range(accounts, { limit: 0 }), []);
      assert.equal(await db().get(accounts, "dave"), undefined, "not yet");
    });
    assert.deepEqual(await db().getMany(accounts, ["carol", "dave"]), [undefined, 2n]);
    // Without a read, it is one write.
    await db().transact((tx) => tx.delete(accounts, "dave"));
    assert.equal(await db().get(accounts, "dave"), undefined);
    assert.equal(await db().transact(() => 7), 7);
  });

  test(`${kind}: one that throws writes nothing`, async () => {
    const failed = db().transact(async (tx) => {
      tx.put(vaults, "erin", 1n);
      await tx.get(accounts, "erin");
      throw new RangeError("not enough");
    });
    await assert.rejects(failed, { name: "RangeError", message: "not enough" });
    assert.equal(await db().get(vaults, "erin"), undefined);
  });

  test(`${kind}: values that expire are read and written on both shards`, async () => {
    const brief = { expiresIn: 2_000 };
    await db().write(new Batch().put(accounts, "heidi", 5n, brief).put(vaults, "heidi", 1n));
    const moved = await db().transact(async (tx) => {
      const [from = 0n, to = 0n] = await Promise.all([
        tx.get(accounts, "heidi"),
        tx.get(vaults, "heidi"),
      ]);
      tx.put(accounts, "heidi", 0n);
      tx.put(vaults, "heidi", from + to, brief);
      return from + to;
    });
    assert.equal(moved, 6n);
    assert.equal(await db().get(vaults, "heidi"), 6n);
    await node.until(async () => (await db().get(vaults, "heidi")) === undefined);
    assert.equal(await db().get(accounts, "heidi"), 0n, "it lasts now");
  });

  test(`${kind}: a key added to a range that was read counts as a change`, async () => {
    const book = (who: string) =>
      db().transact(async (tx) => {
        const taken = await tx.range(bookings, { prefix: ["room"] });
        if (taken.length === 0) tx.put(bookings, ["room", who], true);
        return taken.length === 0;
      });
    const booked = await Promise.all(["alice", "bob", "carol"].map(book));
    assert.equal(booked.filter(Boolean).length, 1);
    assert.equal((await db().range(bookings, { prefix: ["room"] })).length, 1);
  });

  test(`${kind}: it runs again when what it read changed`, async () => {
    let runs = 0;
    const seen = await db().transact(async (tx) => {
      runs += 1;
      const held = await tx.get(accounts, "frank");
      if (runs === 1) await db().put(accounts, "frank", 5n);
      tx.put(vaults, "frank", held ?? 0n);
      return held;
    });
    assert.deepEqual([runs, seen, await db().get(vaults, "frank")], [2, 5n, 5n]);
  });
}

test("what it threw over values that never stood together is not told", async () => {
  await plain.transact((tx) => {
    tx.put(accounts, "grace", 1n);
    tx.put(vaults, "grace", 1n);
  });
  let runs = 0;
  const sum = await plain.transact(async (tx) => {
    runs += 1;
    const one = await tx.get(accounts, "grace");
    if (runs === 1) {
      await plain.transact((other) => {
        other.put(accounts, "grace", 2n);
        other.put(vaults, "grace", 2n);
      });
    }
    const other = await tx.get(vaults, "grace");
    if (one !== other) throw new Error("they differ");
    return one;
  });
  assert.deepEqual([runs, sum], [2, 2n]);
});

test("it is over once its function returned", async () => {
  let kept: Transaction | undefined;
  await plain.transact(async (tx) => {
    kept = tx;
    await tx.get(accounts, "alice");
  });
  assert.throws(() => kept?.put(accounts, "alice", 0n), /has ended/);
  await assert.rejects(async () => kept?.get(accounts, "alice"), /has ended/);
});
