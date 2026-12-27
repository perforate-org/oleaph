import { expect, test } from "nsh/test";

import { fare, member, other, raft, seen, shard } from "./fakes";
import { bySpace, bytesOf, leaderOf, registryOf, served, shardsOf, spanned } from "./shards";

const three = [member("1"), member("2"), member("3")];
const load = { reads: 7, writes: 1, bytes: 0 };
const follows = raft({ role: "follower", leader: "2", bytes: 9, term: 3 });

test("a shard is told of by its leader where it answers", () => {
  const leads = shard("1", "0", raft({ leader: "2", bytes: 10, term: 3, load }), three);
  const [placed] = shardsOf(seen([shard("1", "0", follows, three)], { others: [other("2", { fare: fare(leads) })] }));
  expect(placed).toMatchObject({ id: "1", keys: null, nodes: ["1", "2", "3"], told: { by: "2" } });
  expect(served(placed)).toEqual(load);
  expect(leaderOf(placed)).toBe("Node 2");
  expect(bytesOf(placed)).toBe(10);
});

test("a leader that is silent or was replaced is not believed", () => {
  const was = (standing: "silent" | "answering") => {
    const fares = fare(shard("1", "0", raft({ leader: "2", term: 2, load }), three));
    return shardsOf(seen([shard("1", "0", follows, three)], { others: [other("2", { standing, fare: fares })] }))[0];
  };
  for (const placed of [was("silent"), was("answering")]) {
    expect(placed.told?.by).toBe("1");
    expect(served(placed)).toBe(null);
  }
});

test("a shard that nobody told of is known by its place", () => {
  const cluster = {
    spaces: [],
    shards: [
      { id: "0", space: "0", keys: [], nodes: ["1"] },
      { id: "4", space: "2", keys: [], nodes: ["8"] },
    ],
  };
  const spaces = bySpace(seen([], { cluster }));
  expect([...spaces.keys()]).toEqual(["2"]);
  expect(registryOf(seen([], { cluster }))).toMatchObject({ id: "0", nodes: ["1"] });
  expect(registryOf(seen([]))).toBe(null);
  const [placed] = spaces.get("2") ?? [];
  expect(placed).toMatchObject({ id: "4", nodes: ["8"], told: null });
  expect(leaderOf(placed)).toBe("Not known");
});

test("keys read as words", () => {
  expect(spanned([{ from: "", until: null }])).toBe("All");
  expect(spanned([{ from: "", until: "m" }])).toBe("Before m");
  expect(spanned([{ from: "m", until: null }])).toBe("From m");
  expect(spanned([{ from: "a", until: "b" }, { from: "c", until: "d" }])).toBe("From a to before b, From c to before d");
  expect(spanned([])).toBe("None");
});
