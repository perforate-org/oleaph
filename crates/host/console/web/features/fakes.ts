// What a node might say, for the tests.
import type { Bft, Cft, Fare, Member, Other, Overview, Shard } from "./api";

export const raft = (more: Partial<Cft> = {}): Cft => ({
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

export const bft = (more: Partial<Bft> = {}): Bft => ({
  assurance: "bft",
  epoch: 1,
  height: 1,
  standing: "abreast",
  tolerates: 1,
  since: null,
  ...more,
});

export const member = (id: string, more: Partial<Member> = {}): Member => ({
  id,
  addr: `10.0.0.${id}:7001`,
  votes: "voter",
  behind: null,
  given: null,
  ...more,
});

export const shard = (id: string, space: string, replica: Cft | Bft, members = [member("1")]): Shard => ({
  id,
  space,
  members,
  replica,
});

export const fare = (...shards: Shard[]): Fare => ({ version: "0", started: 0, room: null, shards });

export const other = (id: string, more: Partial<Other> = {}): Other => ({
  id,
  addr: `10.0.0.${id}:7001`,
  standing: "answering",
  last: 0,
  fare: null,
  ...more,
});

export const seen = (shards: Shard[], more: Partial<Overview> = {}): Overview => ({
  ...fare(...shards),
  asOf: 0,
  node: { id: "1", peer: "10.0.0.1:7001,key", doors: {} },
  others: [],
  cluster: null,
  ...more,
});
