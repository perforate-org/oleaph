import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import {
  type Cluster,
  connect,
  Decimal,
  DecodeError,
  Float,
  type Graph,
  Json,
  type Space,
  type NodeId,
  OleaphError,
  type QueryParameter,
  t,
  Temporal,
  ZonedTime,
} from "../ts/index.ts";
import { Node } from "./node.ts";

let node: Node;
let cluster: Cluster;
/** The same over HTTP, whose space is one of its own. */
let remote: Cluster;
/** The same, which checks itself what the node says. */
let checking: Cluster;
let db: Space;

before(async () => {
  node = await Node.start();
  cluster = await connect(node.url, { keyDir: node.client, charters: [node.charter] });
  db = await cluster.space();
  remote = await node.web();
  checking = await node.letters();
});

after(async () => {
  cluster?.close();
  remote?.close();
  checking?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: string) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

/** Two people, the first of whom follows the second. */
async function two(graph: Graph): Promise<[NodeId, NodeId]> {
  const alice = await graph.addNode({ labels: ["Person"] });
  const bob = await graph.addNode({ labels: ["Person"], near: [alice] });
  await graph.addEdge(alice, bob, "FOLLOWS", { since: 2020 });
  return [alice, bob];
}

test("a parameter comes back as the value it was", async () => {
  const given: { [name: string]: QueryParameter } = {
    nothing: null,
    yes: true,
    text: "héllo",
    bytes: Uint8Array.of(0, 255),
    half: 0.5,
    zero: -0,
    least: -(1n << 63n),
    unsigned: (1n << 64n) - 1n,
    wide: -(1n << 127n),
    widest: (1n << 128n) - 1n,
    signed256: -(1n << 255n),
    unsigned256: (1n << 256n) - 1n,
    price: new Decimal(-125n, 1),
    longest: new Decimal(10n ** 38n - 1n, 38),
    list: [1n, "two", [false]],
    record: { a: 1n, b: { c: null } },
  };
  const names = Object.keys(given);
  const asked = names.map((name) => `$${name} AS ${name}_`).join(", ");
  const { columns, rows } = await db.gql(`RETURN ${asked}`, given);
  assert.deepEqual(columns, names.map((name) => `${name}_`));
  assert.deepEqual(rows.map(Object.values), [Object.values(given)]);
});

test("a date, a time or a duration keeps its type, and GQL reads it so", async () => {
  for (const [value, type, text] of [
    [Temporal.PlainDate.from("1969-12-31"), t.plainDate, "1969-12-31"],
    [Temporal.PlainTime.from("23:59:59.999999999"), t.plainTime, "23:59:59.999999999"],
    [Temporal.PlainDateTime.from("9999-12-31T23:59:59.5"), t.plainDateTime, "9999-12-31T23:59:59.5"],
    [Temporal.Instant.from("1969-12-31T23:59:55.1Z"), t.instant, "1969-12-31T23:59:55.1Z"],
    [Temporal.ZonedDateTime.from("2026-12-25T09:30+09:00[+09:00]"), t.zonedDateTime, "2026-12-25T09:30:00+09:00"],
    [Temporal.Duration.from("P1MT5.000000005S"), t.duration, "P1MT5.000000005S"],
    [ZonedTime.from("09:30:00Z"), t.zonedTime, "09:30:00"],
    [ZonedTime.from("09:30:00-03:30"), t.zonedTime, "09:30:00-03:30"],
  ] as const) {
    const result = await db.gql("RETURN $v AS v, CAST($v AS STRING) AS text", { v: value });
    const [row] = result.as({ v: type as t.ColumnType<typeof value>, text: t.text });
    assert.deepEqual([String(row?.v), row?.text], [String(value), text]);
  }
});

test("a Float is a float, and a plain number without a fraction an integer", async () => {
  const { rows } = await db.gql("RETURN $a / 2 AS a, $b / 2 AS b", { a: new Float(5), b: 5 });
  assert.deepEqual(rows, [{ a: 2.5, b: new Decimal(25n, 1) }]);
});

test("a number is a float where a column is declared one, whoever writes it", async () => {
  await db.sql("CREATE TABLE cup (id INT PRIMARY KEY, ml DOUBLE PRECISION, sold BIGINT)");
  await db.sql("INSERT INTO cup (id, ml) VALUES ($1, $2)", [1, 5]);
  await db.gql("INSERT (:cup {id: 2, ml: $ml})", { ml: 5 });
  const third = await db.graph.addNode({ labels: ["cup"], properties: { id: 3, ml: 5 } });
  await db.graph.addNode({ labels: ["cup"], properties: { id: 4 } });
  await db.gql("MATCH (c:cup {id: 4}) SET c.ml = $ml", { ml: 5 });
  await db.transact(async (tx) => {
    await tx.graph.addNode({ labels: ["cup"], properties: { id: 5, ml: 5 } });
  });

  const { rows } = await db.gql("MATCH (c:cup) RETURN c.ml AS ml, c.ml / 2 AS half");
  assert.deepEqual(rows, Array(5).fill({ ml: 5, half: 2.5 }));

  await db.graph.setProperties(third, { ml: 2n ** 53n + 1n, sold: 2 ** 53 });
  const rounded = await db.sql("SELECT ml, sold FROM cup WHERE id = 3");
  assert.deepEqual(rounded.rows, [{ ml: 2 ** 53, sold: 2n ** 53n }]);
  await assert.rejects(db.sql("UPDATE cup SET sold = $1", [5.5]), failing("type-mismatch"));
});

test("an integer and a float are equal where nothing is declared", async () => {
  await db.gql("INSERT (:Jug {ml: $a}), (:Jug {ml: $b})", { a: 5, b: new Float(5) });
  const found = await db.gql("MATCH (c:Jug {ml: $ml}) RETURN c.ml AS ml", { ml: 5 });
  assert.deepEqual(found.as({ ml: t.number }), [{ ml: 5 }, { ml: 5 }]);
});

test("an integral number is an integer, and a date a datetime", async () => {
  const when = new Date(-1500);
  const result = await db.gql("RETURN $n / 2 AS half, $moment AS moment", { n: 5, moment: when });
  assert.deepEqual(result.rows[0]?.["half"], new Decimal(25n, 1));
  assert.deepEqual(result.as({ half: t.number, moment: t.date }), [
    { half: 2.5, moment: when },
  ]);
  await assert.rejects(db.gql("RETURN $n", { n: 1n << 256n }), RangeError);
  await assert.rejects(db.gql("RETURN $n", { n: undefined as never }), TypeError);
  await assert.rejects(db.gql("RETURN $n", { n: new Date(NaN) }), RangeError);
});

test("the graph is asked in SQL as well", async () => {
  await db.sql("INSERT INTO pets (name, age) VALUES ($1, $2), ('Tom', 3)", ["Rex", 5]);
  const older = "SELECT name FROM pets WHERE age > $1";
  assert.deepEqual((await db.sql(older, [4])).rows, [{ name: "Rex" }]);
  assert.deepEqual((await db.graph.snapshot().sql(older, [9])).rows, []);
  assert.deepEqual((await db.gql("MATCH (p:pets) RETURN count(*) AS n")).rows, [{ n: 2n }]);
  await assert.rejects(db.sql("SELECT"), failing("invalid-argument"));
});

test("a table refuses what it does not hold", async () => {
  await db.sql("CREATE TABLE owners (id INTEGER PRIMARY KEY, name TEXT NOT NULL)");
  const add = "INSERT INTO owners (id, name) VALUES ($1, $2)";
  await db.sql(add, [1, "Ann"]);
  await assert.rejects(db.sql(add, [1, "Bob"]), failing("already-exists"));
  await assert.rejects(db.sql(add, [2, null]), failing("constraint-violation"));
  await assert.rejects(db.sql(add, ["two", "Bob"]), failing("type-mismatch"));
  assert.deepEqual((await db.sql("SELECT * FROM owners")).rows, [{ id: 1, name: "Ann" }]);
});

test("a column of json keeps documents", async () => {
  await db.sql("CREATE TABLE notes (id INTEGER PRIMARY KEY, body JSONB)");
  const add = "INSERT INTO notes (id, body) VALUES ($1, $2)";
  const body = { tags: ["a", null], at: { x: 0.1, far: 1e300, whole: 2 ** 40 } };
  const documents = [body, new Json(body), new Json("a"), '{"n": 1}', new Json(null)];
  for (const [id, document] of documents.entries()) await db.sql(add, [id, document]);
  const kept = await db.sql("SELECT body FROM notes ORDER BY id");
  assert.deepEqual(kept.rows.map((row) => row.body), [body, body, "a", { n: 1 }, null]);
  const found = "SELECT id FROM notes WHERE body @> $1 ORDER BY id";
  const same = await db.sql(found, [new Json({ at: { x: 0.1 } })]);
  assert.deepEqual(same.rows, [{ id: 0 }, { id: 1 }]);
});

/** The cluster whose space `name` a test is to use. */
function behind(name: string): Cluster {
  return { web: remote, letters: checking }[name] ?? cluster;
}

for (const kind of ["default", "ledger", "web", "letters"]) {
  test(`${kind}: a query sees nodes, edges and paths by their names`, async () => {
    const here = await behind(kind).space(kind);
    const graph = here.graph;
    const [alice, bob] = await two(graph);
    const result = await here.gql(
      "MATCH (a:Person)-[e:FOLLOWS]->(b) WHERE element_id(a) = $id RETURN a, e, element_id(b) AS id",
      { id: alice },
    );
    const shape = { a: t.node, e: t.edge, id: t.nodeId };
    const person = (id: NodeId) => ({ id, labels: ["Person"], properties: {} });
    const [a, b] = [person(alice), person(bob)];
    const e = { label: "FOLLOWS", from: alice, to: bob, properties: { since: 2020n } };
    assert.deepEqual(result.as(shape), [{ a, e, id: bob }]);
    const walks = await here.gql("MATCH q = (:Person)-[:FOLLOWS]->{1,3}(b) RETURN q");
    assert.deepEqual(walks.as({ q: t.path }), [{ q: { nodes: [a, b], edges: [e] } }]);
    const count = await here.gql("MATCH (:Person)-[:FOLLOWS]->(b) RETURN count(b) AS n");
    assert.deepEqual(count.as({ n: t.number }), [{ n: 1 }]);
  });
}

for (const kind of ["default", "ledger", "web", "letters"]) {
  test(`${kind}: a query changes the graph, all of it or not at all`, async () => {
    const here = await behind(kind).space(kind);
    const text = "INSERT (r:Robot {name: $name})-[:MADE]->(:Robot {name: 'R2'}) RETURN r";
    const made = await here.gql(text, { name: "R1" });
    const [row] = made.as({ r: t.node });
    assert.deepEqual([row?.r.labels, row?.r.properties], [["Robot"], { name: "R1" }]);
    const names = async () => {
      const found = await here.gql("MATCH (r:Robot) RETURN r.name AS name ORDER BY name");
      return found.as({ name: t.text }).map(({ name }) => name);
    };
    await here.gql("MATCH (r:Robot) WHERE element_id(r) = $id SET r.name = 'R3'", {
      id: row?.r.id ?? null,
    });
    assert.deepEqual(await names(), ["R2", "R3"]);
    await assert.rejects(here.gql("MATCH (r:Robot) SET r.name = 1 / 0"), failing("query-failed"));
    assert.deepEqual(await names(), ["R2", "R3"], "nothing changed");
    await here.gql("MATCH (r:Robot) DETACH DELETE r");
    assert.deepEqual(await names(), []);
  });
}

test("a query that cannot be answered says why", async () => {
  await assert.rejects(db.gql("MATCH"), failing("invalid-argument"));
  const place = { code: "invalid-argument", message: /'RETRUN' at line 2, column 1$/ };
  await assert.rejects(db.gql("MATCH (p:Person)\nRETRUN p.name"), place);
  await assert.rejects(db.gql("RETURN $missing"), failing("invalid-argument"));
  await assert.rejects(db.gql("RETURN 1 AS a, 2 AS a"), failing("invalid-argument"));
  await assert.rejects(db.gql("FOR x IN 1 RETURN x"), failing("query-failed"));
});

test("a result is read as the shape it is given, or not at all", async () => {
  const query = "RETURN 1 AS one, 'a' AS words, NULL AS nothing, [1, 2] AS many, $r AS r";
  const result = await db.gql(query, { r: { a: "b", c: 1 } });
  assert.deepEqual(
    result.as({
      one: t.bigint,
      words: t.any,
      nothing: t.nullable(t.text),
      many: t.list(t.number),
      r: t.record({ a: t.text }),
    }),
    [{ one: 1n, words: "a", nothing: null, many: [1, 2], r: { a: "b" } }],
  );
  const { text, number, bool, bytes, plainDate, date, record, list } = t;
  for (const shape of [
    { two: number },
    { one: text },
    { one: bool },
    { words: number },
    { words: t.bigint },
    { words: bytes },
    { words: plainDate },
    { words: date },
    { nothing: text },
    { many: list(text) },
    { many: record({}) },
    { r: record({ d: text }) },
    { r: record({ toString: text }) },
    { r: t.node },
  ]) {
    assert.throws(() => result.as(shape), DecodeError, Object.keys(shape)[0]);
  }
  const large = await db.gql("RETURN $n AS n", { n: 2n ** 53n });
  assert.throws(() => large.as({ n: number }), DecodeError);
  assert.deepEqual(large.as({ n: t.bigint }), [{ n: 2n ** 53n }]);
});
