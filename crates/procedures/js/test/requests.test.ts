// How often each may ask an app for something, as the database hears of it.

import assert from "node:assert/strict";
import { test } from "node:test";

import { limitRequests, procedures } from "../src/index.ts";

test("an app says its limits on one card, if it has any", () => {
  const { catalog } = procedures({});
  assert.deepEqual(catalog(), []);
  limitRequests("/*", { each: "address", times: 600, per: 60_000 });
  limitRequests("POST /login", { each: "caller", times: 10, per: 1_000 });
  limitRequests("/*", { each: "address", fuel: 20e9, per: 86_400_000 });
  const said = catalog().map(({ name, description }) => [name, description]);
  assert.deepEqual(said, [
    [
      "oleaph:limits",
      "600 60000 address /*\n10 1000 caller POST /login\n20000000000fuel 86400000 address /*",
    ],
  ]);
});
