// Keys and values: the players of a game, and their scores.

import { Batch, defineMap, OleaphError, t } from "@oleaph/client";
import { join } from "./cluster.ts";

type Player = { name: string; level: number };

// A map has a name, and types for its keys and its values. A key may be a
// tuple: scores lie by their season, and in it by their points.
const players = defineMap("players", t.text, t.json<Player>());
const coins = defineMap("coins", t.text, t.i64);
const claims = defineMap("claims", t.text, t.bool);
const scores = defineMap("scores", t.tuple(t.u32, t.u32, t.text), t.bool);

const cluster = await join();
const db = await cluster.space("default");

// Write a value, and read it back.
await db.put(players, "alice", { name: "Alice", level: 1 });
const alice = await db.get(players, "alice");
console.log(`${alice?.name} is at level ${alice?.level}`);

// Change a value by what it is. If another write comes between, this runs again.
await db.update(players, "alice", (player) => player && { ...player, level: player.level + 1 });
console.log(`now at level ${(await db.get(players, "alice"))?.level}`);

// Add to a number where it is kept, but never below a least.
await db.put(coins, "alice", 100n);
console.log(`${await db.add(coins, "alice", -30n, { min: 0n })} coins left`);
try {
  await db.add(coins, "alice", -500n, { min: 0n });
} catch (error) {
  if (!(error instanceof OleaphError)) throw error;
  console.log(`not enough coins: ${error.code}`);
}

// A bonus once a day: the claim is gone after a day, and there is room for the next.
const claimBonus = async () => {
  try {
    await db.insert(claims, "alice", true, { expiresIn: 24 * 60 * 60_000 });
    console.log("here is the bonus of the day");
  } catch (error) {
    if (!(error instanceof OleaphError)) throw error;
    console.log(`no more bonus today: ${error.code}`);
  }
};
await db.delete(claims, "alice"); // as if a day had passed since the last run
await claimBonus();
await claimBonus();

// Several writes, all or none.
await db.write(
  new Batch()
    .put(scores, [1, 120, "alice"], true)
    .put(scores, [1, 300, "bob"], true)
    .put(scores, [1, 210, "carol"], true)
    .put(scores, [2, 999, "dave"], true),
);

// The best two of season 1: entries come in the order of their keys.
for (const [[, points, name]] of await db.range(scores, { prefix: [1], reverse: true, limit: 2 })) {
  console.log(`${name}: ${points}`);
}

// Pay: reads and writes of several keys, as one. If another write comes
// between, this runs again; if it throws, nothing is written.
await db.put(coins, "bob", 5n);
await db.transact(async (tx) => {
  const [alice = 0n, bob = 0n] = await tx.getMany(coins, ["alice", "bob"]);
  if (alice < 50n) throw new Error("not enough coins");
  tx.put(coins, "alice", alice - 50n);
  tx.put(coins, "bob", bob + 50n);
});
console.log(`alice has ${await db.get(coins, "alice")}, bob ${await db.get(coins, "bob")}`);

cluster.close();
