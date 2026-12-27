// Dates and times: posts of the last week, the newest first.

import { t, Temporal } from "@oleaph/client";
import { join } from "./cluster.ts";

const cluster = await join();
const db = await cluster.namespace("default");

// What an earlier run left.
await db.gql("MATCH (a:Author) DETACH DELETE a");
await db.gql("MATCH (p:Post) DETACH DELETE p");

// With an index by time at each author, the newest posts are found without
// reading the older ones.
await db.gql("CREATE INDEX newest IF NOT EXISTS FOR (a)-[p:POSTED]->() ON (a, p.at)");

// Dates and times are JavaScript's own `Temporal`: a day is a PlainDate, and a
// moment an Instant.
await db.gql("INSERT (:Author {name: $name, joined: $joined})", {
  name: "Alice",
  joined: Temporal.PlainDate.from("2026-02-28"),
});
for (const [text, at] of [
  ["Hello", "2026-12-01T09:00:00Z"],
  ["Winter is here", "2026-12-21T07:30:00Z"],
  ["Happy holidays", "2026-12-24T15:00:00Z"],
] as const) {
  await db.gql(
    `MATCH (a:Author {name: $name})
     INSERT (a)-[:POSTED {at: $at}]->(:Post {text: $text})`,
    { name: "Alice", text, at: Temporal.Instant.from(at) },
  );
}

// A program would ask Temporal.Now.instant().
const now = Temporal.Instant.from("2026-12-25T00:00:00Z");
const posts = await db.gql(
  `MATCH (a:Author {name: $name})-[p:POSTED]->(post:Post)
   WHERE p.at >= $since
   RETURN post.text AS text, p.at AS at ORDER BY at DESC LIMIT 10`,
  { name: "Alice", since: now.subtract({ hours: 7 * 24 }) },
);
for (const { text, at } of posts.as({ text: t.text, at: t.instant })) {
  // The database keeps the moment. Which day that is depends on where one is.
  const there = at.toZonedDateTimeISO("Asia/Tokyo");
  console.log(`${there.toPlainDate()} ${there.toPlainTime()} ${text}`);
}

const authors = await db.gql("MATCH (a:Author) RETURN a.name AS name, a.joined AS joined");
for (const { name, joined } of authors.as({ name: t.text, joined: t.plainDate })) {
  console.log(`${name} joined on ${joined}, first anniversary ${joined.add({ years: 1 })}`);
}

cluster.close();
