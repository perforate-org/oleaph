import { expect, open, test } from "nsh/test";

test("an operator sees a space, chooses another, and signs out", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:ledger");
  expect(app.texts()).toContain("Epoch 7 · height 81,234");
  await app.press("label:Open the menu");
  await app.press("label:Space ledger, BFT · 4 members");
  await app.press("text:shop");
  await app.waitFor("text:2 of 2 shards here");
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
