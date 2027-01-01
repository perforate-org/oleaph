// The page's host in tests: it answers what a test's node would.
const node = {
  id: "1",
  peer: "10.0.0.1:7001,ed25519:8f1c",
  doors: { http: "10.0.0.1:8080", postgres: "0.0.0.0:5432" },
};
const member = (id, more = {}) => ({ id, addr: `10.0.0.${id}:7001`, votes: "voter", behind: null, given: null, ...more });
const raft = (more) => ({
  assurance: "cft", role: "leader", term: 4, leader: "1", last: 1250, applied: 1250,
  bytes: 48 * 1024 * 1024, load: { reads: 1240, writes: 86, bytes: 90000 }, ...more,
});
const three = [member("1"), member("2"), member("3")];
const idle = { reads: 0, writes: 0, bytes: 0 };
const GIB = 1024 ** 3;
const four = [member("1", { given: 8120 }), member("2", { given: 8102 }), member("3", { given: 7984 }), member("4", { given: 2310 })];
const committee = (standing) => ({ id: "7", space: "2", members: four, replica: { assurance: "bft", epoch: 7, height: 81234, standing, tolerates: 1, since: 1798261200000 } });
const fare = (free, shards) => ({ version: "0.0.1", started: 1798340000000, room: { free: free * GIB, total: 512 * GIB }, shards });
export const overview = {
  asOf: 1798347600000,
  node,
  ...fare(353, [
    { id: "0", space: "0", members: [member("1", { behind: 0 }), member("2", { behind: 0 }), member("3", { behind: 0 })], replica: raft({ load: { reads: 2, writes: 0, bytes: 0 }, bytes: 4096 }) },
    { id: "1", space: "1", members: [member("1", { behind: 0 }), member("2", { behind: 0 }), member("3", { behind: 12 })], replica: raft() },
    { id: "3", space: "1", members: three, replica: raft({ role: "follower", leader: "2", applied: 1249, load: idle }) },
    committee("abreast"),
  ]),
  others: [
    {
      id: "2", addr: "10.0.0.2:7001", standing: "answering", last: 1798347594000,
      fare: fare(348, [
        { id: "0", space: "0", members: three, replica: raft({ role: "follower", load: idle }) },
        { id: "3", space: "1", members: [member("1", { behind: 1 }), member("2", { behind: 0 }), member("3", { behind: 0 })], replica: raft({ role: "leader", leader: "2", load: { reads: 420, writes: 35, bytes: 40000 } }) },
        committee("abreast"),
      ]),
    },
    { id: "3", addr: "10.0.0.3:7001", standing: "answering", last: 1798347594000, fare: fare(41, [{ id: "1", space: "1", members: three, replica: raft({ role: "follower", load: idle }) }]) },
    { id: "4", addr: "10.0.0.4:7001", standing: "silent", last: 1798347060000, fare: null },
  ],
  cluster: {
    spaces: [
      { id: "1", name: "shop", assurance: "cft" },
      { id: "2", name: "ledger", assurance: "bft" },
    ],
    shards: [
      { id: "0", space: "0", keys: [{ from: "", until: null }], nodes: ["1", "2", "3"] },
      { id: "1", space: "1", keys: [{ from: "", until: "order/5" }], nodes: ["1", "2", "3"] },
      { id: "3", space: "1", keys: [{ from: "order/5", until: null }], nodes: ["1", "2", "3"] },
      { id: "7", space: "2", keys: [{ from: "", until: null }], nodes: ["1", "2", "3", "4"] },
    ],
  },
};
const minutes = Array.from({ length: 180 }, (_, at) => at);
const track = {
  at: minutes.map((at) => overview.asOf - (180 - at) * 60_000),
  reads: minutes.map((at) => 1000 + at), writes: minutes.map(() => 80), bytes: minutes.map((at) => at * 1024),
};
const shop = (minutes, more) => ({
  at: overview.asOf - minutes * 60_000, app: "shop", trigger: "http", asked: "/pay", status: 200, rows: null, failed: null, level: "info",
  request: "019414f2-9d40-7c3a-9f1e-5b7c2d8e4a10", shard: "1", version: "3fa94c17be02", took: 12400, effort: null, times: 1, nodes: ["1"], printed: 0, lines: [], ...more,
});
const calls = [
  shop(1, {
    status: 500, level: "error", took: 48200, printed: 9,
    lines: [{ number: 0, level: "info", text: "charging order 5120" }, { number: 7, level: "error", text: "card declined: insufficient funds" }, { number: 8, level: "info", text: "rolled back" }],
  }),
  shop(4, { asked: "/orders", took: 1830000, printed: 1, lines: [{ number: 0, level: "warn", text: "stock is low: 3 left of order 5118" }] }),
  shop(7, { app: "@database", trigger: "sql", asked: "SELECT title FROM post WHERE body LIKE ?", status: null, rows: 212, took: 310000, effort: { waited: 0, read: 48210, indexes: [] }, shard: null, version: null }),
  shop(8, { app: "@database", trigger: "sql", asked: "INSERT INTO post (id) VALUES (?)", status: null, failed: "23505 unique_violation", level: "error", times: 41, took: 9000, shard: null, version: null }),
  shop(9, { app: "mail", trigger: "message", asked: "send", status: null, took: 640, nodes: ["2"], printed: 1, lines: [{ number: 0, level: "info", text: "sent 1 receipt" }] }),
  shop(1500, { trigger: "procedure", asked: "restock", status: null, failed: "no supplier for item 77", level: "error", took: 3100 }),
];
const event = (minutes, level, asked, nodes) =>
  shop(minutes, { app: "@node", trigger: "node", asked, level, status: null, took: 0, shard: null, version: null, nodes });
const events = [
  event(9, "warn", "n4 does not answer", ["1", "2", "3"]),
  event(31, "error", "4% of the disk is free", ["3"]),
  event(52, "info", "leads s3 from now on, in term 4", ["2"]),
  event(1510, "info", "oleaph 0.0.1 starts at 10.0.0.1:7001", ["1"]),
];
const RANK = { warn: ["warn", "error"], error: ["error"] };
const logged = ({ app, level, text }) => ({
  apps: ["mail", "shop", "@database"],
  missing: ["n4 did not answer: timed out"],
  calls: (app === "@node" ? events : calls).filter((call) =>
    (app === undefined || call.app === app) &&
    (level === undefined || [call.level, ...call.lines.map((line) => line.level)].some((one) => RANK[level].includes(one))) &&
    (text === undefined || JSON.stringify(call).includes(text))),
});
const hour = 3_600_000;
const home = { service: "github", issuer: "https://token.actions.githubusercontent.com", repository: "1296269" };
const job = (id, code, commit, run) => ({ kind: "publisher", id, ...home, name: "octocat/storefront", code, commit, run });
const main = { kind: "branch", name: "main" };
const change = (back, what, version, by) => ({ at: overview.asOf - back * hour, change: what, version, by });
const storefront = {
  live: "3fa85f64a1b2",
  built: {
    go: "go1.27.5", sdk: "v0.3.1", commit: "6dcb09b5b57875f334f61aebed695e2e4193db5e", fix: "go1.27.6",
    flaws: [{ id: "GO-2026-1234", summary: "Excessive memory use in net/http", fixed: "go1.27.6" }],
  },
  before: ["0b9c2d7e44f1", "71aa90e5c2d8"],
  tried: ["e2407bb1956c"],
  rollout: {
    turn: 7, version: "9c1e4abf0d37", at: 1, over: overview.asOf + 6 * 60_000,
    steps: [{ share: 0, lasts: 300 }, { share: 500, lasts: 600 }, { share: 2500, lasts: 600 }, { share: 5000, lasts: 600 }],
    failed: { new: 2, old: 1, shadow: 0 }, others: "asBefore",
  },
  publishers: [
    { id: "8d5e01", ...home, workflow: ".github/workflows/oleaph-storefront.yml", may: "live", code: main, bucket: "assets" },
    { id: "8d5e02", ...home, workflow: ".github/workflows/oleaph-storefront.yml", may: "pull", code: null, bucket: "assets" },
    { id: "8d5e03", service: "key", issuer: "2vxsx-fae5q-kaaaa", repository: null, workflow: null, may: "candidate", code: null, bucket: null },
  ],
  history: [
    change(0.05, "tried", "9c1e4abf0d37", { kind: "controller", principal: "xkbqi-2qaaa-aaaah-qbpqq-cai" }),
    change(3, "live", "3fa85f64a1b2", job("8d5e01", main, "6dcb09b5b57875f334f61aebed695e2e4193db5e", "1296")),
    change(20, "switched", "0b9c2d7e44f1", { kind: "operator" }),
    change(21, "live", "b8d3310ee1a0", job("8d5e01", main, "f20b7d3b57875f334f61aebed695e2e4193db5e1", "1290")),
    change(90, "live", "0b9c2d7e44f1", job("8d5e01", main, "71aa90eb57875f334f61aebed695e2e4193db5e2", "1244")),
    ...Array.from({ length: 9 }, (_, at) => change(100 + at, "live", "71aa90e5c2d8", { kind: "operator" })),
  ],
};
const apps = {
  storefront,
  "storefront-pr-12": {
    live: "5b82fd3e07b1", built: null, before: [], tried: [], rollout: null, publishers: [],
    history: [change(5, "live", "5b82fd3e07b1", job("8d5e02", { kind: "pull", name: "12" }, "a91f0020d4c5f1b8d3310e07b1c944d0a87f20b7", "1301"))],
  },
  mailer: { live: null, built: null, before: [], tried: [], rollout: null, publishers: [], history: [] },
};
// Those of the space that a committee keeps, whose controllers alone let others in.
const accounts = {
  accounts: {
    live: "c41d09be7f52", built: null, before: ["1f6e83d0a975"], tried: ["aa07d5e3b618"], rollout: null, publishers: [],
    history: [
      change(2, "tried", "aa07d5e3b618", { kind: "controller", principal: "xkbqi-2qaaa-aaaah-qbpqq-cai" }),
      change(30, "live", "c41d09be7f52", { kind: "controller", principal: "xkbqi-2qaaa-aaaah-qbpqq-cai" }),
    ],
  },
};
const APPS = { 1: apps, 2: accounts };
// What becomes of the storefront's version on its way.
const steer = ({ turn, word }) => {
  const { rollout } = storefront;
  if (rollout?.turn !== turn) return { state: "refused", why: "it is on its way no more" };
  if (word === "abort") storefront.rollout = null;
  else if (word === "hold" || word === "resume") storefront.rollout = { ...rollout, over: word === "hold" ? null : overview.asOf };
  else storefront.rollout = { ...rollout, at: word.next + 1, over: overview.asOf + 10 * 60_000 };
  return { state: "steered" };
};
const linked = {
  publishers: { branch: "8d5e04", pulls: "8d5e05" },
  files: [
    { path: "oleaph.toml", text: '[mailer]\nnode = "https://db.example.com"\nspace = "shop"\n', place: "added" },
    { path: ".github/workflows/oleaph-mailer.yml", text: "on:\n  push:\n    branches: [main]\n", place: "new" },
  ],
};
const link = (wish) =>
  wish.repository === "https://github.com/octocat/mailer"
    ? { state: "linked", linked }
    : { state: "refused", why: `${wish.repository}: the service knows no such repository` };
const read = {
  app: { name: "oleaph-1f3a9c20", picking: "https://github.com/apps/oleaph-1f3a9c20/installations/new" },
  repositories: ["mailer", "storefront", "notes", "docs", "website", "design-tokens"].map((name, at) => ({
    url: `https://github.com/octocat/${name}`, visibility: at % 2 === 0 ? "private" : "public",
  })),
};
// The people of the shop, each of whom knows the next.
const person = (id, name) => ({ id, labels: ["Person"], properties: { age: 30 + id, name } });
const PEOPLE = ["Ada", "Bob", "Cleo"].map((name, at) => person(at + 1, name));
const knows = (from, to) => ({ label: "KNOWS", from, to, properties: {} });
const LABELS = { 1: { sees: "something", nodes: ["Order", "Person"], edges: ["KNOWS"] }, 2: { sees: "nothing", nodes: [], edges: [] } };
function queried({ space, language, query, parameters }) {
  if (query.includes("INSERT")) return { state: "refused", why: "a query that changes something is not supported" };
  if (language === "sql") return { state: "found", columns: ["name", "age"], rows: [["Ada", 31], [null, { a: 1 }]], rest: "some" };
  if (parameters === undefined) return { state: "found", columns: ["n"], rows: [[PEOPLE[0]], [PEOPLE[1]]], rest: "none" };
  const { id, skip } = parameters;
  const rows = space === "shop" && id === 2 ? [[knows(1, 2), PEOPLE[0]], [knows(2, 3), PEOPLE[2]]] : [];
  return { state: "found", columns: ["e", "b"], rows: rows.slice(skip), rest: "none" };
}
export function createHost() {
  let out = false;
  let github = read;
  return {
    call(name, data) {
      if (name === "leave") { out = true; return null; }
      if (name === "history") return track;
      if (name === "logs") return logged(data.options);
      if (name === "apps") return APPS[data] ?? null;
      if (name === "labels") return LABELS[data];
      if (name === "query") return queried(data);
      if (name === "github") return { state: "told", ...github };
      if (name === "connect") return `${data}: no such organization`;
      if (name === "pick") return null;
      if (name === "disconnect") { github = { app: null, repositories: [] }; return { state: "told", ...github }; }
      if (name === "link") return link(data);
      if (name === "steer") return steer(data);
      if (out) return { state: "out", why: "" };
      return { state: "in", operator: "abcde-fghij-klmno", overview };
    },
  };
}
