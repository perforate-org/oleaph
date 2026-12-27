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
