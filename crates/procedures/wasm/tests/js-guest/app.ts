// An app written in JS that the tests of oleaph-wasm call: a Hono handler
// and the procedures that take what it sends. Built to
// tests/js-guest.wasm by build.sh.

import { Hono } from "hono";
import { Card, db, defineMap, every, Failed, fired, procedures, sockets, t } from "@oleaph/app";
import { serve } from "@oleaph/app/hono";

/** The count, under the key `count` of the app's space. */
const counts = defineMap("counts", t.text, t.i64);

/** A job that adds the moment it was due to the count, every second. */
const ticking = every("tick", 1_000, ({ at }) => {
  db.add(counts, "count", at);
});

/** A job that always fails. */
const failing = every("fail", 1_000, () => {
  throw new Failed("the job failed");
});

const jobs: Record<string, typeof ticking> = { tick: ticking, fail: failing };

/** A chat room over WebSockets, which counts who is in it. */
const room = sockets({
  open(socket) {
    socket.subscribe("room");
    socket.send(`welcome, ${db.add(counts, "room", 1n)} here`);
  },
  message(socket, said) {
    socket.publish("room", typeof said === "string" ? said.toUpperCase() : said);
  },
  close() {
    db.add(counts, "room", -1n);
  },
});

const app = new Hono();
app.get("/", (c) => c.text("hello"));
app.get("/empty", (c) => c.body(null, 204));
app.post("/room", (c) => room(c.req.raw));
app.get("/count", (c) => c.text(String(db.get(counts, "count") ?? 0n)));
app.post("/count", (c) => c.text(String(db.add(counts, "count", 1n))));
app.post("/list", (c) => {
  for (const [at, name] of ["ann", "bob", "cat"].entries()) {
    db.put(counts, name, BigInt(at));
  }
  const options = c.req.query("reverse") === undefined ? {} : { reverse: true };
  const names = db.range(counts, { ...options, limit: 2 }).map(([name]) => name);
  return c.text(names.join(" "));
});
app.get("/add", (c) => {
  try {
    return c.text(String(db.add(counts, "count", 1n)));
  } catch (error) {
    return c.text(String(error), 403);
  }
});
app.get("/caller", (c) => c.json(db.caller()));
app.get("/now", (c) => c.text(`${Date.now()} ${db.now()}`));
app.get("/random", (c) => c.text(String(Math.random())));
app.get("/users/:id", (c) => c.json({ id: c.req.param("id"), q: c.req.query("q") ?? null }));
app.post("/echo", async (c) => c.text(await c.req.text()));
app.post("/say", async (c) => {
  db.publish("room", await c.req.text());
  return c.text("said");
});
app.get("/say", (c) => {
  try {
    db.publish("room", "hi");
    return c.text("said");
  } catch (error) {
    return c.text(String(error), 403);
  }
});
app.post("/later", async (c) => {
  db.schedule({ at: BigInt(await c.req.text()), handler: "rang", context: new TextEncoder().encode("later") });
  return c.text("set");
});
app.get("/fetch", async (c) => {
  try {
    return c.text(await (await fetch("https://example.com/")).text());
  } catch (error) {
    return c.text(`refused: ${error}`, 502);
  }
});

app.post("/jobs/:name/:verb", (c) => {
  const job = jobs[c.req.param("name")];
  if (job === undefined) return c.text("no such job", 404);
  if (c.req.param("verb") === "start") job.start();
  else job.stop();
  return c.text(String(job.running()));
});

serve(app, ["/"]);
export { incomingHandler } from "@oleaph/app/hono";

export const { call, catalog } = procedures(
  {
    rang(call) {
      const { context } = fired(call.args);
      const sum = db.add(counts, "count", 10n);
      db.publish("room", new TextEncoder().encode(`rang ${sum}`));
      return `${new TextDecoder().decode(context)} ${sum}`;
    },
    fail() {
      throw new Failed("no");
    },
    /** The rows of the query of the first argument, whose `$name` is the second. */
    ask(call) {
      const { columns, rows } = db.gql(call.text(0), { name: call.text(1), at: 7n });
      return JSON.stringify({ columns, rows }, (_, value) => (typeof value === "bigint" ? `${value}n` : value));
    },
    /** What a query says of dates and times, by the `Temporal` the build adds. */
    dated() {
      const zoned = Temporal.ZonedDateTime.from("2026-12-25T09:30+09:00[+09:00]");
      const given = { day: Temporal.PlainDate.from("2026-12-31").add({ months: 2 }), zoned };
      const { rows } = db.gql("RETURN $day AS day, $zoned AS zoned", given);
      const refused = [
        () => zoned.withTimeZone("Asia/Tokyo"),
        () => given.day.toLocaleString(),
      ].map((ask) => {
        try {
          return `${ask()}`;
        } catch (error) {
          return (error as Error).name;
        }
      });
      const clock = [Temporal.Now.timeZoneId(), Temporal.Now.instant().epochMilliseconds === Date.now()];
      return JSON.stringify([rows, clock, refused]);
    },
  },
  [Card.update("rang", "Takes a timer's firing: adds ten to the count.").reads(counts)],
);
