import { expect, test } from "nsh/test";

import type { Bft, Cft } from "./api";
import { bft, raft, seen, shard } from "./fakes";
import { counted, healthOfAll, isRegistryStuck, keepsApps, sized, spacesOf } from "./spaces";

test("a space is told of by its name, and by its id where the node has no registry", () => {
  const cluster = {
    spaces: [{ id: "0", name: "default", assurance: "cft" as const }],
    shards: [
      { id: "0", space: "0", keys: [], nodes: ["1"] },
      { id: "1", space: "0", keys: [], nodes: ["1", "2", "3"] },
    ],
  };
  const [named] = spacesOf(seen([shard("0", "0", raft()), shard("1", "0", raft())], { cluster }));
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
  expect(word(raft())).toBe("Running");
  expect(word(raft({ leader: null, role: "follower" }))).toBe("Stopped");
  expect(word(raft(), raft({ leader: null, role: "candidate" }))).toBe("Partly stopped");
  expect(word(bft())).toBe("Running");
  expect(word(bft(), bft({ standing: "behind" }))).toBe("Catching up");
});

test("the apps of a space are known where its registry is, or its own shards", () => {
  const cluster = {
    spaces: [
      { id: "1", name: "a", assurance: "cft" as const },
      { id: "2", name: "b", assurance: "bft" as const },
    ],
    shards: [],
  };
  const known = seen([], { cluster });
  expect(spacesOf(known).map((space) => keepsApps(known, space))).toEqual([true, false]);
  const alone = seen([shard("4", "1", raft()), shard("7", "2", bft())]);
  expect(spacesOf(alone).map((space) => keepsApps(alone, space))).toEqual([false, true]);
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
