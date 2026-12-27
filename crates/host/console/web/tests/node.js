// The page's host in tests: it answers what a test's node would.
const node = {
  id: "1",
  version: "0.0.1",
  started: 1798340000000,
  peer: "10.0.0.1:7001,ed25519:8f1c",
  doors: { http: "10.0.0.1:8080", postgres: "0.0.0.0:5432" },
};
const member = (id, votes = "voter") => ({ id, addr: `10.0.0.${id}:7001`, votes });
const raft = (more) => ({
  assurance: "cft", role: "leader", term: 4, leader: "1", last: 1250, applied: 1250,
  bytes: 48 * 1024 * 1024, load: { reads: 1240, writes: 86, bytes: 90000 }, ...more,
});
const three = [member("1"), member("2"), member("3")];
export const overview = {
  asOf: 1798347600000,
  node,
  shards: [
    { id: "0", space: "0", members: three, replica: raft({ load: { reads: 2, writes: 0, bytes: 0 }, bytes: 4096 }) },
    { id: "1", space: "1", members: three, replica: raft() },
    { id: "3", space: "1", members: three, replica: raft({ role: "follower", leader: "2", applied: 1249, load: { reads: 0, writes: 0, bytes: 0 } }) },
    { id: "7", space: "2", members: [...three, member("4")], replica: { assurance: "bft", epoch: 7, height: 81234, standing: "abreast" } },
  ],
  cluster: {
    spaces: [
      { id: "1", name: "shop", assurance: "cft" },
      { id: "2", name: "ledger", assurance: "bft" },
    ],
    shards: [
      { id: "1", space: "1", nodes: ["1", "2", "3"] },
      { id: "3", space: "1", nodes: ["1", "2", "3"] },
      { id: "7", space: "2", nodes: ["1", "2", "3", "4"] },
    ],
  },
};
const minutes = Array.from({ length: 180 }, (_, at) => at);
const track = {
  at: minutes.map((at) => overview.asOf - (180 - at) * 60_000),
  reads: minutes.map((at) => 1000 + at), writes: minutes.map(() => 80), bytes: minutes.map((at) => at * 1024),
};
export function createHost() {
  let out = false;
  return {
    call(name) {
      if (name === "leave") { out = true; return null; }
      if (name === "history") return track;
      if (out) return { state: "out", why: "this browser is not signed in" };
      return { state: "in", operator: "abcde-fghij-klmno", overview };
    },
  };
}
