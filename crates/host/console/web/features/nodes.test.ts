import { expect, test } from "nsh/test";

import { bft, fare, member, other, raft, seen, shard } from "./fakes";
import { lagOf, lasting, nodesOf, spareOf, troubleOf } from "./nodes";

const three = [member("1"), member("2"), member("3")];
const MINUTE = 60_000;

test("every node is told of, also one that only the registry names", () => {
  const cluster = { spaces: [], shards: [{ id: "1", space: "0", keys: [], nodes: ["10", "2", "1"] }] };
  const nodes = nodesOf(seen([], { others: [other("2")], cluster }));
  expect(nodes.map(({ id }) => id)).toEqual(["1", "2", "10"]);
  expect(nodes[0]).toMatchObject({ here: true, addr: "10.0.0.1:7001", standing: "answering" });
  expect(nodes[2]).toMatchObject({ here: false, addr: null, standing: "unasked" });
});

test("a time reads in its largest unit", () => {
  expect(lasting(0)).toBe("1 second");
  expect(lasting(59_999)).toBe("59 seconds");
  expect(lasting(MINUTE)).toBe("1 minute");
  expect(lasting(150 * MINUTE)).toBe("2 hours");
  expect(lasting(48 * 60 * MINUTE)).toBe("2 days");
});

test("a shard bears less with each voter that is silent", () => {
  const cft = shard("1", "0", raft(), three);
  expect(spareOf(cft, new Set())).toEqual({ state: "running", more: 1 });
  expect(spareOf(cft, new Set(["2"]))).toEqual({ state: "running", more: 0 });
  expect(spareOf(cft, new Set(["2", "3"]))).toEqual({ state: "stopped" });
  // One that only learns is no loss, and one of two voters is.
  const two = shard("1", "0", raft(), [member("1"), member("2"), member("3", { votes: "learner" })]);
  expect(spareOf(two, new Set(["3"]))).toEqual({ state: "running", more: 0 });
  expect(spareOf(two, new Set(["2"]))).toEqual({ state: "stopped" });
  const committee = shard("1", "0", bft({ tolerates: 1 }), [...three, member("4")]);
  expect(spareOf(committee, new Set(["4"]))).toEqual({ state: "running", more: 0 });
  expect(spareOf(committee, new Set(["3", "4"]))).toEqual({ state: "stopped" });
});

test("a node lacks what the leaders that answer say", () => {
  const says = (behind: number) => shard("1", "0", raft(), [member("1", { behind: 0 }), member("2", { behind })]);
  const both = { others: [other("2", { fare: fare(says(9)) })] };
  expect(lagOf(seen([says(3)], both), "2")).toBe(9);
  expect(lagOf(seen([says(3)], { others: [other("2", { standing: "silent", fare: fare(says(9)) })] }), "2")).toBe(3);
  expect(lagOf(seen([shard("1", "0", raft(), three)]), "2")).toBe(null);
});

test("silent nodes are told of with what it means", () => {
  const shards = [shard("1", "0", raft(), three)];
  const whileSilent = (...silent: string[]) => {
    const others = ["2", "3"].map((id) => other(id, silent.includes(id) ? { standing: "silent", last: 0 } : {}));
    return troubleOf(seen(shards, { asOf: 4 * MINUTE, others }), shards);
  };
  expect(whileSilent()).toBe(null);
  expect(whileSilent("2")).toMatchObject({ tone: "warn", title: "Node 2 has not responded for 4 minutes" });
  expect(whileSilent("2")?.facts).toEqual([
    { label: "Reads and writes", value: "Running" },
    { label: "Can still lose", value: "0 nodes" },
  ]);
  expect(whileSilent("2", "3")).toMatchObject({ tone: "bad", title: "Nodes 2 and 3 have not responded for 4 minutes" });
  expect(whileSilent("2", "3")?.facts).toEqual([
    { label: "Reads and writes", value: "Waiting" },
    { label: "Written data", value: "Kept" },
    { label: "Check", value: "Power and network of nodes 1, 2 and 3" },
  ]);
  const elsewhere = [shard("1", "0", raft())];
  expect(troubleOf(seen(elsewhere, { others: [other("2", { standing: "silent" })] }), elsewhere)).toBe(null);
  const never = troubleOf(seen(shards, { others: [other("2", { standing: "silent", last: null })] }), shards);
  expect(never?.title).toBe("Node 2 has not responded");
});
