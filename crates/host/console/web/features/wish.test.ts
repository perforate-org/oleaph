import { expect, test } from "nsh/test";

import { seen, raft, shard } from "./fakes";
import { spacesOf } from "./spaces";
import { BLANK, wished } from "./wish";

const cluster = { spaces: [{ id: "1", name: "shop", assurance: "cft" as const }], shards: [] };
const [space] = spacesOf(seen([shard("1", "1", raft())], { cluster }));
const NEEDED = { app: "mailer", node: "https://db.example.com", repository: "https://github.com/me/mailer" };

test("a repository is linked once what the node needs is there, without what was left empty", () => {
  expect(wished(space, { ...BLANK, ...NEEDED })).toEqual({ space: "shop", publishing: "live", ...NEEDED });
  const more = { branch: " next ", token: "  ", publishing: "candidate" as const };
  expect(wished(space, { ...BLANK, ...NEEDED, ...more })).toEqual({
    space: "shop",
    ...NEEDED,
    branch: "next",
    publishing: "candidate",
  });
  for (const missing of ["app", "node", "repository"] as const) {
    expect(wished(space, { ...BLANK, ...NEEDED, [missing]: " " })).toBeNull();
  }
});
