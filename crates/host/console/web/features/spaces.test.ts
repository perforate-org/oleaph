import { expect, test } from "nsh/test";

import type { Bft, Cft, Overview, Shard } from "./api";
import { counted, healthOfAll, isRegistryStuck, sized, spacesOf } from "./spaces";

const raft = (more: Partial<Cft> = {}): Cft => ({
  assurance: "cft",
  role: "leader",
  term: 1,
  leader: "1",
  last: 5,
  applied: 5,
  bytes: 10,
  load: { reads: 0, writes: 0, bytes: 0 },
  ...more,
});
const shard = (id: string, space: string, replica: Cft | Bft): Shard => ({
  id,
  space,
  members: [{ id: "1", addr: "10.0.0.1:7001", votes: "voter" }],
  replica,
});
const seen = (shards: Shard[], cluster: Overview["cluster"] = null): Overview => ({
  asOf: 0,
  node: { id: "1", version: "0", started: 0, peer: "10.0.0.1:7001,key", doors: {} },
  shards,
  cluster,
});

test("a space is told of by its name, and by its id where the node has no registry", () => {
  const cluster = {
    spaces: [{ id: "0", name: "default", assurance: "cft" as const }],
    shards: [
      { id: "0", space: "0", nodes: ["1"] },
      { id: "1", space: "0", nodes: ["1", "2", "3"] },
    ],
  };
  const [named] = spacesOf(seen([shard("0", "0", raft()), shard("1", "0", raft())], cluster));
  expect(named).toMatchObject({ name: "default", shards: 1, nodes: 3 });
  expect(named.held.map(({ id }) => id)).toEqual(["1"]);
  const [bare] = spacesOf(seen([shard("4", "9", raft())]));
  expect(bare).toMatchObject({ name: "Space 9", shards: null, nodes: 1 });
});

test("a space is as well as its worst shard", () => {
  const word = (...replicas: (Cft | Bft)[]) => {
    const [space] = spacesOf(seen(replicas.map((replica, at) => shard(String(at + 1), "1", replica))));
    return healthOfAll(space).word;
  };
  const bft = (standing: Bft["standing"]): Bft => ({ assurance: "bft", epoch: 1, height: 1, standing });
  expect(word(raft())).toBe("Running");
  expect(word(raft({ leader: null, role: "follower" }))).toBe("Stopped");
  expect(word(raft(), raft({ leader: null, role: "candidate" }))).toBe("Partly stopped");
  expect(word(bft("abreast"))).toBe("Running");
  expect(word(bft("abreast"), bft("behind"))).toBe("Catching up");
});

test("the registry is no space's, and is told of on its own", () => {
  const stuck = seen([shard("0", "0", raft({ leader: null, role: "follower" }))]);
  expect(isRegistryStuck(stuck)).toBe(true);
  expect(spacesOf(stuck)).toEqual([]);
  expect(isRegistryStuck(seen([shard("0", "0", raft())]))).toBe(false);
});

test("sizes and counts read as words", () => {
  expect(sized(0)).toEqual({ value: "0", unit: "B" });
  expect(sized(1023)).toEqual({ value: "1023", unit: "B" });
  expect(sized(1536)).toEqual({ value: "1.5", unit: "KiB" });
  expect(sized(300 * 1024 ** 3)).toEqual({ value: "300", unit: "GiB" });
  expect(counted(1, "shard")).toBe("1 shard");
  expect(counted(1200, "shard")).toBe("1,200 shards");
});
