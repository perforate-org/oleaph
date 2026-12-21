# @oleaph/app

Oleaph Apps in JavaScript: an app's HTTP handler, written with
[Hono](https://hono.dev), and its procedures, built into a Wasm component
with [ComponentizeJS](https://github.com/bytecodealliance/ComponentizeJS).

```ts
import { Hono } from "hono";
import { Map, db, fired, keys, procedures, values } from "@oleaph/app";
import { serve } from "@oleaph/app/hono";

const counts = Map.named("counts", keys.text, values.i64);

const app = new Hono();
app.get("/count", (c) => c.text(String(db.get(counts, "count") ?? 0n)));
app.post("/count", (c) => c.text(String(db.add(counts, "count", 1n))));
app.post("/later", (c) => {
  db.schedule({ at: db.now() + 60_000n, handler: "rang" });
  return c.text("set");
});

serve(app);
export { incomingHandler } from "@oleaph/app/hono";

export const { call, catalog } = procedures({
  rang(call) {
    fired(call.args);
    return String(db.add(counts, "count", 10n));
  },
});
```

```sh
npx oleaph-js build app.ts app.wasm
```

- Keys and values lie as `oleaph-data` lays them out
  (`crates/access/data/tests/layout.json` holds the bytes both check), so
  a JS app, a Rust app and a client read each other's maps.
- The app runs on every replica alike: `Date.now()` reads the call's
  moment and stands still, `Math.random()` and `crypto` are seeded from
  the call, `fetch` is refused (send an outcall with `db.callOut`), and a
  timer waits forever (set one with `db.schedule`).
- A `GET` or `HEAD` is a query: a write refuses.
- The component holds a JS engine, about 12 MB.
