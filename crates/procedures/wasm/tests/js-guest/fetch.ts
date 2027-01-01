// An app that calls other servers with fetch, as any program does.
import { db, defineMap, procedures, t } from "@oleaph/app";
import { serve } from "@oleaph/app/hono";
import { Hono } from "hono";

const seats = defineMap("seats", t.text, t.text);
const app = new Hono();

app.get("/none", (c) => c.text("none"));

app.get("/one", async (c) => {
  const began = Date.now();
  const answer = await fetch(`${c.req.query("at")}/hello?b=2&a=%2F1`);
  return c.text(`${answer.status} ${await answer.text()} ${Date.now() - began}`);
});

app.get("/all", async (c) => {
  const answers = await Promise.all([0, 1, 2, 3, 4].map((n) => fetch(`${c.req.query("at")}/n/${n}`)));
  return c.json(await Promise.all(answers.map((answer) => answer.text())));
});

app.get("/refused", async (c) => {
  try {
    await fetch(`${c.req.query("at")}/x`);
    return c.text("answered");
  } catch (why) {
    return c.text(String(why));
  }
});

// Several seats, with commas between them, are paid for together.
app.post("/claim/:seats", async (c) => {
  const wanted = c.req.param("seats").split(",");
  for (const seat of wanted) {
    const by = db.get(seats, seat);
    if (by !== undefined) return c.text(`taken by ${by}`, 409);
  }
  for (const seat of wanted) db.put(seats, seat, c.req.query("by") ?? "");
  const paid = await fetch(`${c.req.query("at")}/pay`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ seat: wanted.join(), order: crypto.randomUUID() }),
  });
  if (!paid.ok) {
    for (const seat of wanted) db.delete(seats, seat);
    return c.text("not paid", 402);
  }
  return c.text("yours");
});

serve(app, ["/"]);
export { incomingHandler } from "@oleaph/app/hono";
export const { call, catalog } = procedures({}, []);
