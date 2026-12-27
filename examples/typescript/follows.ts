// A graph: people, whom they follow, and whom they may want to.

import { t } from "@oleaph/client";
import { join } from "./cluster.ts";

const cluster = await join();
const db = await cluster.namespace("default");
const graph = db.graph;

// What an earlier run left.
await db.gql("MATCH (p:Person) DETACH DELETE p");

// Nodes have labels and properties. An edge leads from one to another.
const person = (name: string) => graph.addNode({ labels: ["Person"], properties: { name } });
const alice = await person("Alice");
const bob = await person("Bob");
const carol = await person("Carol");
const dave = await person("Dave");
await graph.addEdge(alice, bob, "FOLLOWS", { since: 2020 });
await graph.addEdge(alice, carol, "FOLLOWS", { since: 2024 });
await graph.addEdge(bob, dave, "FOLLOWS", { since: 2021 });
await graph.addEdge(carol, dave, "FOLLOWS", { since: 2025 });

// Step by step from a node.
console.log(`Alice follows ${await graph.degree(alice, { label: "FOLLOWS" })}`);

// Or by a query in GQL. What comes from outside is a parameter, never a part
// of the query's text.
const followed = await db.gql(
  `MATCH (:Person {name: $name})-[f:FOLLOWS]->(p:Person)
   RETURN p.name AS name, f.since AS since ORDER BY since`,
  { name: "Alice" },
);
// `as` checks the columns, and gives them their types.
for (const { name, since } of followed.as({ name: t.text, since: t.number })) {
  console.log(`${name}, since ${since}`);
}

// Whom those she follows follow, and how many of them do.
const suggested = await db.gql(
  `MATCH (:Person {name: $name})-[:FOLLOWS]->(friend)-[:FOLLOWS]->(p:Person)
   RETURN p.name AS name, count(friend) AS friends ORDER BY friends DESC`,
  { name: "Alice" },
);
for (const { name, friends } of suggested.as({ name: t.text, friends: t.number })) {
  console.log(`maybe ${name}: followed by ${friends}`);
}

// Queries change the graph too, each making all of its changes or none.
await db.gql(
  `MATCH (a:Person {name: $from}), (b:Person {name: $to})
   INSERT (a)-[:FOLLOWS {since: 2026}]->(b)`,
  { from: "Alice", to: "Dave" },
);
console.log(`Alice follows ${await graph.degree(alice, { label: "FOLLOWS" })}`);

cluster.close();
