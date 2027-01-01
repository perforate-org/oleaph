import assert from "node:assert/strict";
import { test } from "node:test";

// Not by `index.ts`, whose names bring the polyfill with them.
import { loadTemporal, temporal } from "../src/query/engine.ts";

test("dates are read by the engine's Temporal, or by a polyfill once it is loaded", async () => {
  const own = (globalThis as { Temporal?: unknown }).Temporal;
  if (own === undefined) {
    assert.throws(temporal, /not loaded yet/);
  }
  await loadTemporal();
  assert.equal(String(temporal().PlainDate.from("2024-02-29").add({ years: 1 })), "2025-02-28");
  if (own !== undefined) {
    assert.equal(temporal(), own);
  }
  // By the same classes as those that a program names.
  const { Temporal, ZonedTime } = await import("../src/index.ts");
  assert.ok(ZonedTime.from("09:30:00Z").time instanceof Temporal.PlainTime);
  assert.equal(temporal().PlainTime, Temporal.PlainTime);
});
