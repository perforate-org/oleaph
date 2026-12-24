import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import {
  type Cluster,
  connect,
  Decimal,
  EdgeLabel,
  type Graph,
  type Namespace,
  type NodeId,
  NodeLabel,
  OleaphError,
  type QueryParameter,
  t,
  type TemporalParts,
  TemporalValue,
} from "../ts/index.ts";
import { Reader } from "../ts/frame.ts";
import { putGql, putSql, readResult } from "../ts/query.ts";
import { Node } from "./node.ts";

const PERSON = new NodeLabel(0);
const FOLLOWS = new EdgeLabel(0);

let node: Node;
let cluster: Cluster;
let db: Namespace;

before(async () => {
  node = await Node.start();
  cluster = await connect({ keyDir: node.client, peers: [node.peer], charters: [node.charter] });
  db = await cluster.namespace();
});

after(async () => {
  cluster?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: string) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

/** Two people, the first of whom follows the second. */
async function two(graph: Graph): Promise<[NodeId, NodeId]> {
  const alice = await graph.addNode({ labels: [PERSON] });
  const bob = await graph.addNode({ labels: [PERSON], near: [alice] });
  await graph.addEdge(alice, bob, FOLLOWS);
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
    price: new Decimal(-1250n, 2),
    longest: new Decimal((1n << 96n) - 1n, 28),
    list: [1n, "two", [false]],
    record: { a: 1n, b: { c: null } },
    date: new TemporalValue({ kind: "date", days: -1 }),
    time: new TemporalValue({ kind: "time", nanos: 1n }),
    localTime: new TemporalValue({ kind: "local-time", nanos: 86_399_999_999_999n }),
    datetime: new TemporalValue({ kind: "datetime", seconds: -5n, nanos: 999_999_999 }),
    localDatetime: new TemporalValue({ kind: "local-datetime", seconds: 5n, nanos: 1 }),
    zonedDatetime: new TemporalValue({ kind: "zoned-datetime", seconds: 5n, nanos: 1, offset: -3600 }),
    zonedTime: new TemporalValue({ kind: "zoned-time", nanos: 5n, offset: 3600 }),
    duration: new TemporalValue({ kind: "duration", months: -1, nanos: -5n }),
  };
  const names = Object.keys(given);
  const asked = names.map((name) => `$${name} AS ${name}_`).join(", ");
  const { columns, rows } = await db.gql(`RETURN ${asked}`, given);
  assert.deepEqual(columns, names.map((name) => `${name}_`));
  assert.deepEqual(rows.map(Object.values), [Object.values(given)]);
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

test("a query lies as its language and text, then its parameters", () => {
  assert.deepEqual([...putGql("", {}).frame], [1, 0, 0, 0, 0, 30, 0, 0, 0, 0]);
  assert.deepEqual([...putSql("", []).frame], [2, 0, 0, 0, 0, 28, 0, 0, 0, 0]);
});

test("the graph is asked in SQL as well", async () => {
  await db.sql("INSERT INTO pets (name, age) VALUES ($1, $2), ('Tom', 3)", ["Rex", 5]);
  const result = await db.sql("SELECT name FROM pets WHERE age > $1", [4]);
  assert.deepEqual(result.rows, [{ name: "Rex" }]);
  assert.deepEqual((await db.gql("MATCH (p:pets) RETURN count(*) AS n")).rows, [{ n: 2n }]);
  await assert.rejects(db.sql("SELECT"), failing("invalid-argument"));
});

test("narrow numbers are read by their width", () => {
  const column = [1, 0, 0, 0, 1, 0, 0, 0, 97];
  const read = (rows: number, ...values: number[]) =>
    readResult(new Reader(Uint8Array.of(...column, rows, 0, 0, 0, ...values)));
  const integers = [2, 255, 3, 254, 255, 4, 253, 255, 255, 255, 8, 255, 9, 254, 255];
  const others = [10, 253, 255, 255, 255, 15, 0, 0, 0, 63];
  const halves = [14, 0, 193, 14, 1, 0, 14, 0, 252, 14, 1, 124];
  assert.deepEqual(read(4, ...halves).rows.flatMap(Object.values), [-2.5, 2 ** -24, -Infinity, NaN]);
  assert.deepEqual(read(7, ...integers, ...others).rows.flatMap(Object.values), [
    -1,
    -2,
    -3,
    255,
    65_534,
    4_294_967_293,
    0.5,
  ]);
  assert.throws(() => read(1, 99), failing("internal"));
});

test("a decimal is written as it is read", () => {
  for (const [text, units, scale] of [
    ["-12.50", -1250n, 2],
    ["0.05", 5n, 2],
    ["-0.05", -5n, 2],
    ["7", 7n, 0],
  ] as const) {
    const decimal = Decimal.parse(text);
    assert.deepEqual(decimal, new Decimal(units, scale));
    assert.equal(`${decimal}`, text);
    assert.equal(decimal.toNumber(), Number(text));
  }
  for (const text of ["", "1.", ".5", "1e3", "0x1"]) {
    assert.throws(() => Decimal.parse(text), RangeError);
  }
  assert.throws(() => new Decimal(1n << 96n), RangeError);
  assert.throws(() => new Decimal(1n, 29), RangeError);
});

test("a date, a time or a duration is written as ISO 8601 has it", () => {
  const [seconds, offset] = [1_798_104_600n, 32_400];
  for (const [text, parts] of [
    ["1969-12-31", { kind: "date", days: -1 }],
    ["2024-02-29", { kind: "date", days: 19_782 }],
    ["0000-03-01", { kind: "date", days: -719_468 }],
    ["-000001-12-31", { kind: "date", days: -719_529 }],
    ["+010000-01-01", { kind: "date", days: 2_932_897 }],
    ["+5881580-07-11", { kind: "date", days: 2 ** 31 - 1 }],
    ["00:00:00.000000001Z", { kind: "time", nanos: 1n }],
    ["23:59:59.9", { kind: "local-time", nanos: 86_399_900_000_000n }],
    ["01:02:03-03:30", { kind: "zoned-time", nanos: 3_723_000_000_000n, offset: -12_600 }],
    ["1969-12-31T23:59:59.5Z", { kind: "datetime", seconds: -1n, nanos: 500_000_000 }],
    ["2026-12-24T09:30:00", { kind: "local-datetime", seconds, nanos: 0 }],
    ["2026-12-24T18:30:00+09:00", { kind: "zoned-datetime", seconds, nanos: 0, offset }],
    ["1970-01-01T00:00:01+00:00:01", { kind: "zoned-datetime", seconds: 0n, nanos: 0, offset: 1 }],
    ["PT0S", { kind: "duration", months: 0, nanos: 0n }],
    ["P14M", { kind: "duration", months: 14, nanos: 0n }],
    ["-P1MT1.5S", { kind: "duration", months: -1, nanos: -1_500_000_000n }],
    ["P1MT-0.5S", { kind: "duration", months: 1, nanos: -500_000_000n }],
  ] satisfies Array<[string, TemporalParts]>) {
    assert.equal(String(new TemporalValue(parts)), text);
  }
  const moment = new Date(-1500);
  assert.equal(String(TemporalValue.from(moment)), "1969-12-31T23:59:58.5Z");
});

for (const kind of ["default", "ledger"]) {
  test(`${kind}: a query sees nodes, edges and paths by their names`, async () => {
    const here = await cluster.namespace(kind);
    const graph = here.graph;
    const [alice, bob] = await two(graph);
    await graph.nameLabel(PERSON, "Person");
    await graph.nameLabel(PERSON, "Person");
    await graph.nameLabel(FOLLOWS, "FOLLOWS");
    const result = await here.gql(
      "MATCH (a:Person)-[e:FOLLOWS]->(b) WHERE element_id(a) = $id RETURN a, e, element_id(b) AS id",
      { id: alice },
    );
    const shape = { a: t.node, e: t.edge, id: t.nodeId };
    const person = (id: NodeId) => ({ id, labels: ["Person"], properties: {} });
    const [a, b] = [person(alice), person(bob)];
    const e = { label: "FOLLOWS", from: alice, to: bob };
    assert.deepEqual(result.as(shape), [{ a, e, id: bob }]);
    const walks = await here.gql("MATCH q = (:Person)-[:FOLLOWS]->{1,3}(b) RETURN q");
    assert.deepEqual(walks.as({ q: t.path }), [{ q: { nodes: [a, b], edges: [e] } }]);
    const count = await here.gql("MATCH (:Person)-[:FOLLOWS]->(b) RETURN count(b) AS n");
    assert.deepEqual(count.as({ n: t.number }), [{ n: 1 }]);
  });
}

for (const kind of ["default", "ledger"]) {
  test(`${kind}: a query changes the graph, all of it or not at all`, async () => {
    const here = await cluster.namespace(kind);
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

test("a label has one name, and a name one label", async () => {
  const graph = db.graph;
  await graph.nameLabel(new NodeLabel(7), "City");
  await assert.rejects(graph.nameLabel(new NodeLabel(7), "Town"), failing("already-exists"));
  await assert.rejects(graph.nameLabel(new NodeLabel(8), "City"), failing("already-exists"));
  await graph.nameLabel(new EdgeLabel(8), "City");
  await assert.rejects(graph.nameLabel(new NodeLabel(9), ""), failing("invalid-argument"));
  await assert.rejects(graph.nameLabel(new NodeLabel(40_000), "Far"), failing("invalid-argument"));
});

test("a query that cannot be answered says why", async () => {
  await assert.rejects(db.gql("MATCH"), failing("invalid-argument"));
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
  const { text, number, bool, bytes, temporal, date, record, list } = t;
  for (const shape of [
    { two: number },
    { one: text },
    { one: bool },
    { words: number },
    { words: t.bigint },
    { words: bytes },
    { words: temporal },
    { words: date },
    { nothing: text },
    { many: list(text) },
    { many: record({}) },
    { r: record({ d: text }) },
    { r: record({ toString: text }) },
    { r: t.node },
  ]) {
    assert.throws(() => result.as(shape), failing("type-mismatch"), Object.keys(shape)[0]);
  }
  const large = await db.gql("RETURN $n AS n", { n: 2n ** 53n });
  assert.throws(() => large.as({ n: number }), failing("type-mismatch"));
  assert.deepEqual(large.as({ n: t.bigint }), [{ n: 2n ** 53n }]);
});
