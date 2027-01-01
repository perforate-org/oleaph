import { expect, test } from "nsh/test";

import type { App, Change, Code, Job, Publisher, Rollout } from "./api";
import { ago, authorOf, codeOf, commitUrl, dated, done, flawUrl, goOf, listed, outdated, suppliersOf, standing, versionsOf } from "./versions";

const OPERATOR = { kind: "operator" } as const;

const job = (more: Partial<Job> = {}): Job => ({
  kind: "publisher",
  id: "1",
  service: "github",
  issuer: "https://token.actions.githubusercontent.com",
  repository: "7",
  name: "octocat/shop",
  code: { kind: "branch", name: "main" },
  commit: "6dcb09b5",
  run: "9",
  ...more,
});

const publisher = (id: string, more: Partial<Publisher> = {}): Publisher => {
  const { service, issuer, repository } = job();
  return { id, service, issuer, repository, workflow: "deploy.yml", may: "live", code: null, bucket: null, ...more };
};

const change = (at: number, what: Change["change"], version: string, by: Change["by"] = OPERATOR): Change => ({
  at,
  change: what,
  version,
  by,
});

const app = (more: Partial<App> = {}): App => ({
  live: null,
  built: null,
  before: [],
  tried: [],
  rollout: null,
  publishers: [],
  history: [],
  ...more,
});

test("a version is told of by what first put it, not by who switched to it", () => {
  const put = change(1, "live", "aa", job());
  const shop = app({
    live: "aa",
    before: ["bb"],
    tried: ["cc"],
    history: [change(4, "switched", "aa"), change(3, "tried", "cc"), change(2, "live", "aa"), put],
  });
  expect(versionsOf(shop)).toEqual([
    { id: "aa", standing: "live", put },
    { id: "cc", standing: "candidate", put: change(3, "tried", "cc") },
    // What put it is forgotten by now.
    { id: "bb", standing: "previous", put: null },
  ]);
  // One on its way is told of by how it began, and is no candidate.
  const rollout: Rollout = {
    turn: 1, version: "dd", steps: [{ share: 500, lasts: 60 }], at: 0, over: 1,
    failed: { new: 0, old: 0, shadow: 0 }, others: "asBefore",
  };
  const began = change(5, "5%", "dd");
  expect(versionsOf({ ...shop, rollout, history: [began, ...shop.history] })[1]).toEqual(
    { id: "dd", standing: "rolling", put: began },
  );
  expect(standing(shop).word).toBe("Live");
  expect(versionsOf(app())).toEqual([]);
  expect(standing(app()).word).toBe("No version");
});

test("a repository has the name that its last job told, and its number until then", () => {
  const publishers = [publisher("1"), publisher("2", { repository: "8" }), publisher("3", { may: "pull" })];
  const history = [
    change(3, "live", "cc", job({ name: "octocat/renamed" })),
    change(2, "live", "bb", job({ issuer: "https://gitlab.com", repository: "8", name: "other/shop" })),
    change(1, "live", "aa", job()),
  ];
  const told = suppliersOf(app({ publishers, history }));
  expect(told.map(({ name }) => name)).toEqual(["octocat/renamed", "Repository 8"]);
  expect(told.map((one) => one.publishers.map(({ id }) => id))).toEqual([["1", "3"], ["2"]]);
});

test("a machine is told of by its key, whatever it says of the code", () => {
  const key = { service: "key", issuer: "2vxsx-fae-aaaaa", repository: null } as const;
  const said = job({ ...key, name: "https://git.example/shop", run: null });
  const publishers = [publisher("1", { ...key, workflow: null })];
  const [machine] = suppliersOf(app({ publishers, history: [change(1, "live", "aa", said)] }));
  expect(machine?.name).toBe("2vxsx-fae…");
  expect(authorOf(said)).toBe("Key 2vxsx-fae…");
  expect(commitUrl(said)).toBe(null);
});

test("a commit is found where its repository is, unless that is not known", () => {
  expect(commitUrl(job())).toBe("https://github.com/octocat/shop/commit/6dcb09b5");
  const gitlab = { service: "gitlab", issuer: "https://git.example.com:8443" } as const;
  expect(commitUrl(job({ ...gitlab, name: "a/b/c?d" }))).toBe("https://git.example.com:8443/a/b/c%3Fd/-/commit/6dcb09b5");
  expect(commitUrl(job({ issuer: "https://git.example.com/_services/token" }))).toBeNull();
  expect(commitUrl(job({ commit: "../.." }))).toBeNull();
  expect(commitUrl(OPERATOR)).toBeNull();
});

test("who made a change, and from which code, is told in words", () => {
  expect(authorOf(OPERATOR)).toBe("Operator");
  expect(authorOf({ kind: "controller", principal: "xkbqi-2qaaa-aaaah" })).toBe("Controller xkbqi-2qaaa…");
  expect(authorOf(job())).toBe("octocat/shop");
  const words = (kind: Code["kind"], name: string | null) => codeOf({ kind, name });
  expect(words("branch", "main")).toBe("Branch main");
  expect(words("tag", "v1")).toBe("Tag v1");
  expect(words("tag", null)).toBe("Any tag");
  expect(words("environment", "shop")).toBe("Environment shop");
  expect(words("pull", "12")).toBe("Pull request 12");
  expect(words("merged", "main")).toBe("Merged into main");
  expect(codeOf(null)).toBe("Pull requests");
});

test("apps are in the order of their names, each with what made its version live", () => {
  const switched = change(3, "switched", "aa");
  const history = [change(4, "tried", "aa"), switched, change(2, "live", "bb"), change(1, "live", "aa")];
  const all = listed({ "shop-pr-10": app(), "shop-pr-9": app(), mailer: app({ live: "aa", history }) });
  expect(all.map(({ name }) => name)).toEqual(["mailer", "shop-pr-9", "shop-pr-10"]);
  expect(all.map(({ since }) => since)).toEqual([switched, null, null]);
});

test("an app is outdated once its Go is known to have a vulnerability", () => {
  const flaw = { id: "GO-2026-1", summary: "Requests in net/http", fixed: "go1.27.6" };
  const built = (flaws: readonly (typeof flaw)[] | null) => app({ built: { go: "go1.27.5", flaws, fix: null } });
  expect([app(), built(null), built([]), built([flaw])].map(outdated)).toEqual([false, false, false, true]);
  expect(goOf("go1.27.5")).toBe("Go 1.27.5");
  expect(flawUrl(flaw.id)).toBe("https://pkg.go.dev/vuln/GO-2026-1");
});

test("how long ago is told from a minute on", () => {
  expect(ago(1000, 60_999)).toBe("Just now");
  expect(ago(1000, 61_000)).toBe("1 minute ago");
});

test("a version that goes to more and more says to how many, and what made it stop", () => {
  const said = (["tried", "shadow", "5%", "100%", "stopped"] as const).map((what) => done(change(0, what, "a")));
  expect(said).toEqual(["Added candidate", "Tried in shadow", "Rolled out to 5%", "Rolled out", "Stopped"]);
  const failed = { new: 3, old: 0, shadow: 0 };
  expect(authorOf({ kind: "rollout", failed })).toBe("Failed 3 people, live version 0 people");
  const found = (["onward", "failing", "elsewhere"] as const).map((what) => authorOf({ kind: "committee", found: what }));
  expect(found).toEqual([
    "Committee",
    "Committee: failed too many people",
    "Committee: stopped on another shard",
  ]);
});

test("a pause says of what and until when, and puts no version", () => {
  const until = Date.UTC(2026, 11, 30, 12);
  const said = ([`paused:POST+/login@${until}`, "unpaused:/admin/*", "pauses:none"] as const).map((what) => change(9, what, "aa"));
  expect(said.map(done)).toEqual([`Paused POST /login until ${dated(until)}`, "Unpaused /admin/*", "Unpaused"]);
  const put = change(1, "live", "aa");
  const paused = app({ live: "aa", history: [...said, put, ...said] });
  expect(versionsOf(paused)[0]?.put).toEqual(put);
  expect(listed({ shop: paused })[0]?.since).toEqual(put);
});
