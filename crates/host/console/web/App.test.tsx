import { expect, open, test } from "nsh/test";

test("an operator sees a space, chooses another, and signs out", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  expect(app.texts()).toContain("Epoch 7 · height 81,234");
  await app.press("label:Open the menu");
  await app.press("label:Space ledger, BFT · 4 members");
  await app.press("text:shop");
  await app.waitFor("text:Holds 2 of 2 shards");
  expect(app.texts()).toContain("1,240");
  expect(app.texts()).toContain("Led by node 2 · 1 entry to apply · 48.0 MiB");
  await app.waitFor("text:peak 1,179 /s");
  await app.press("text:24 hours");
  await app.waitFor("text:peak 1,175 /s");
  await app.press("label:Open the menu");
  await app.press("label:Operator abcde-fghij-klmno");
  await app.press("text:Sign out");
  await app.waitFor("text:Sign in");
});

test("an operator sees the nodes, the shards and the committee", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  // The space bears that one is away, and no more.
  expect(app.texts()).toContain("Node 4 has not responded for 9 minutes");
  const turnTo = async (page: string) => {
    await app.press("label:Open the menu");
    await app.press(`label:${page}`);
  };
  await turnTo("Nodes");
  await app.waitFor("text:3 of 4 responding");
  expect(app.texts()).toContain("92% used");
  expect(app.texts()).toContain("12 entries");
  await turnTo("Shards");
  await app.waitFor("text:Keys: Before order/5");
  expect(app.texts()).toContain("420 /s");
  expect(app.texts()).toContain("Registry");
  await turnTo("Committee");
  await app.waitFor("text:28% of the top");
  // A space without a committee opens at its overview.
  await app.press("label:Open the menu");
  await app.press("label:Space ledger, BFT · 4 members");
  await app.press("text:shop");
  await app.waitFor("text:Holds 2 of 2 shards");
});

test("an operator reads the logs of a space, and narrows them down", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  await app.press("label:Open the menu");
  await app.press("label:Logs");
  await app.waitFor("text:card declined: insufficient funds");
  // The sidebar no longer covers them.
  await app.waitFor("label:Shards", { state: "gone" });
  expect(app.texts()).toContain("n4 did not answer: timed out");
  expect(app.texts()).toContain("no supplier for item 77");
  await app.press("text:/pay");
  await app.waitFor("text:6 lines not kept");
  expect(app.texts()).toContain("019414f2-9d40-7c3a-9f1e-5b7c2d8e4a10");
  await app.press("text:Warnings");
  await app.waitUntil(() => !app.texts().includes("sent 1 receipt"));
  await app.press("text:All");
  await app.waitFor("text:sent 1 receipt");
  await app.press("label:App: all");
  await app.press("text:mail >> nth=1");
  await app.waitUntil(() => !app.texts().includes("/pay"));
  await app.type("label:Search the logs", "refund");
  await app.waitFor("text:No matches");
});

test("an operator reads what happened to the nodes, and what is wrong with them", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  await app.press("label:Open the menu");
  await app.press("label:Events");
  await app.waitFor("text:n4 does not answer");
  expect(app.texts()).toContain("leads s3 from now on, in term 4");
  expect(app.texts()).not.toContain("/pay");
  // The sidebar slides out over them first.
  while (await app.press("text:Warnings").then(() => false, () => true)) {
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  await app.waitUntil(() => !app.texts().includes("leads s3 from now on, in term 4"));
  // What was looked for there is not looked for among the logs.
  await app.press("label:Open the menu");
  await app.press("label:Logs");
  await app.waitFor("text:sent 1 receipt");
  expect(app.texts()).not.toContain("n4 does not answer");
});

test("an operator sees the apps of a space, and one of them", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  await app.press("label:Open the menu");
  await app.press("label:Space ledger, BFT · 4 members");
  await app.press("text:shop");
  await app.press("label:Open the menu");
  await app.press("label:Apps");
  await app.waitFor("text:3 apps");
  // The sidebar no longer covers them.
  await app.waitFor("label:Shards", { state: "gone" });
  expect(app.texts()).toContain("No version");
  expect(app.texts().filter((text) => text === "Outdated Go").length).toBe(1);
  await app.press("label:storefront");
  await app.waitFor("text:Versions");
  for (const text of ["Outdated Go", "Go 1.27.5", "v0.3.1", "GO-2026-1234", "Go 1.27.6"]) {
    expect(app.texts()).toContain(text);
  }
  for (const text of ["Candidate", "Controller xkbqi-2qaaa…", "6dcb09b", "Pull requests", "App of its own", "Switched to"]) {
    expect(app.texts()).toContain(text);
  }
  await app.press("text:Show all 14");
  expect(app.texts()).not.toContain("Show all 14");
  await app.press("label:Back to Apps");
  await app.waitFor("text:3 apps");
});

test("an operator sees the apps of a BFT space, which no repository is linked to from here", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  await app.press("label:Open the menu");
  await app.press("label:Apps");
  await app.waitFor("text:1 app");
  await app.waitFor("label:Shards", { state: "gone" });
  expect(app.texts()).toContain("Node 1");
  expect(app.texts()).not.toContain("Link repository");
  await app.press("label:accounts");
  await app.waitFor("text:Versions");
  for (const text of ["Node 1", "Candidate", "Previous", "Publishers", "Controller xkbqi-2qaaa…"]) {
    expect(app.texts()).toContain(text);
  }
  expect(app.texts()).not.toContain("Link repository");
});

test("an operator links a repository to an app, and is told what to commit", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  await app.press("label:Open the menu");
  await app.press("label:Space ledger, BFT · 4 members");
  await app.press("text:shop");
  await app.press("label:Open the menu");
  await app.press("label:Apps");
  await app.waitFor("label:Shards", { state: "gone" });
  await app.press("label:mailer");
  await app.waitFor("text:Publishers");
  await app.press("text:Link repository");
  await app.type("label:URL", "https://github.com/octocat/none");
  await app.type("label:Cluster URL", "https://db.example.com");
  await app.press("text:Link");
  await app.waitFor("text:https://github.com/octocat/none: the service knows no such repository");
  await app.clear("label:URL");
  await app.type("label:URL", "https://github.com/octocat/mailer");
  await app.press("text:Link");
  await app.waitFor("text:oleaph.toml");
  expect(app.texts()).toContain("Add to the end");
  expect(app.texts()).toContain("New file");
  await app.press("text:Open mailer");
  await app.waitFor("text:Publishers");
});

test("an operator steers a version on its way", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  await app.press("label:Open the menu");
  await app.press("label:Space ledger, BFT · 4 members");
  await app.press("text:shop");
  await app.press("label:Open the menu");
  await app.press("label:Apps");
  await app.waitFor("label:Shards", { state: "gone" });
  await app.press("label:storefront");
  await app.waitFor("text:Rollout");
  expect(app.texts()).toContain("In 6 minutes");
  expect(app.texts()).toContain("2 people");
  await app.press("text:Go to 25%");
  await app.waitFor("text:Go to 50%");
  await app.press("text:Hold");
  await app.waitFor("text:When resumed");
  await app.press("text:Resume");
  await app.waitFor("text:Hold");
  // Nothing is stopped by one press.
  await app.press("text:Abort");
  await app.press("text:Cancel");
  await app.press("text:Abort");
  await app.press("text:Abort 9c1e4abf0d37");
  await app.waitFor("text:Rollout", { state: "gone" });
});

test("an operator links a repository that GitHub was told to show, and disconnects it", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  await app.press("label:Open the menu");
  await app.press("label:Space ledger, BFT · 4 members");
  await app.press("text:shop");
  await app.press("label:Open the menu");
  await app.press("label:GitHub");
  await app.waitFor("text:6 repositories");
  await app.waitFor("label:Shards", { state: "gone" });
  await app.press("label:octocat/mailer");
  await app.waitFor("text:Access token", { state: "gone" });
  // Another is found by a part of its name.
  await app.clear("label:URL");
  await app.waitFor("text:1 more");
  await app.type("label:URL", "TOKENS");
  await app.press("label:octocat/design-tokens");
  await app.waitFor("text:Access token", { state: "gone" });
  await app.clear("label:URL");
  await app.type("label:URL", "https://gitlab.com/octocat/mailer");
  await app.waitFor("text:Access token");

  await app.press("label:Open the menu");
  await app.press("label:GitHub");
  await app.waitFor("text:oleaph-1f3a9c20");
  await app.waitFor("label:Shards", { state: "gone" });
  app.onDialog(({ title }) => (title === "Disconnect GitHub?" ? "Disconnect" : null));
  await app.press("text:Disconnect");
  await app.waitFor("text:Connect GitHub");
  await app.type("label:Organization", "nobody");
  await app.press("text:Connect GitHub");
  await app.waitFor("text:nobody: no such organization");
});

test("an operator asks the graph of a space, and follows its edges", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  await app.press("label:Open the menu");
  await app.press("label:Graph");
  // Nobody granted them anything there.
  await app.waitFor("text:No access");
  await app.waitFor("label:Shards", { state: "gone" });
  const grants = app.texts().flatMap((text) => text.split("\n"));
  for (const what of ["MATCH ON GRAPH CURRENT_GRAPH NODES", "READ ON GRAPH CURRENT_GRAPH EDGES"]) {
    expect(grants).toContain(`gql ledger GRANT ${what} * TO PRINCIPAL 'abcde-fghij-klmno'`);
  }
  await app.press("label:Open the menu");
  await app.press("label:Space ledger, BFT · 4 members");
  await app.press("text:shop");
  await app.waitFor("label:Shards", { state: "gone" });
  await app.press("label:Show Person");
  await app.waitFor("text:2 rows · 2 nodes");
  expect(app.texts()).not.toContain("Cleo");
  await app.press("label:Person Bob");
  await app.waitFor("text:32");
  await app.press("label:Expand");
  await app.press("text:KNOWS");
  // The menu covers what is under it until it is closed.
  await app.waitFor("text:All edges", { state: "gone" });
  await app.waitFor("label:Person Cleo");
  await app.waitFor("text:2 rows · 3 nodes");
  await app.press("text:SQL");
  await app.press("text:Run");
  await app.waitFor("text:First 2 rows");
  for (const text of ["name", "Ada", "31", "NULL", '{"a":1}']) {
    expect(app.texts()).toContain(text);
  }
  await app.press("text:GQL");
  await app.type("label:Query", "INSERT (:Person)");
  await app.press("text:Run");
  await app.waitFor("text:a query that changes something is not supported");
});
