// An app that changed nothing of its data has no structure of a type's later version either.

import assert from "node:assert/strict";
import { test } from "node:test";

import { t } from "@oleaph/data";
import { change } from "../src/migrations.ts";
import { procedures } from "../src/procedures.ts";
import { defineType } from "../src/structure.ts";

test("an app that forgot an upgrade cannot be installed", () => {
  const inner = defineType("inner", (scope) => ({ one: scope.cell("one", t.u64) }), {
    2: (scope) => change(scope.cell("one", t.u64), { up: (one: bigint) => one + 1n }),
  });
  const outer = defineType("outer", (scope) => ({ inner: inner.over(scope.scope("inner")) }));
  outer("a");
  const { catalog } = procedures({ one: () => "" });
  assert.throws(catalog, /the inner within another type is of version 2/);
});
