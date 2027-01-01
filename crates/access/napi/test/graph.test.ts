import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import {
  type Cluster,
  type ErrorCode,
  connect,
  defineMap,
  type Edge,
  type Graph,
  type Space,
  NodeId,
  OleaphError,
  t,
} from "../ts/index.ts";
import { Node } from "./node.ts";

const FOLLOWS = { label: "FOLLOWS" } as const;

let node: Node;
let cluster: Cluster;
/** The same over HTTP, whose space is one of its own. */
let remote: Cluster;
/** The same, which checks itself what the node says. */
let checking: Cluster;
const spaces: Partial<Record<"plain" | "ledger" | "http" | "letters", Space>> = {};

before(async () => {
  node = await Node.start();
  cluster = await connect(node.url, { keyDir: node.client, charters: [node.charter] });
  [spaces.plain, spaces.ledger] = await Promise.all([
    cluster.space(),
    cluster.space("ledger"),
  ]);
  remote = await node.web();
  checking = await node.letters();
  spaces.http = await remote.space();
  spaces.letters = await checking.space();
});

after(async () => {
  cluster?.close();
  remote?.close();
  checking?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: ErrorCode) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

/** `count` new people. */
async function people(graph: Graph, count: number): Promise<NodeId[]> {
  const added: NodeId[] = [];
  for (let at = 0; at < count; at += 1) {
    added.push(await graph.addNode({ labels: ["Person"], properties: { nth: at } }));
  }
  return added;
}

const ascending = (nodes: readonly NodeId[]) => nodes.toSorted((a, b) => a - b);

for (const kind of ["plain", "ledger", "http", "letters"] as const) {
  const here = () => spaces[kind] as Space;

  test(`${kind}: a node is what it was made`, async () => {
    const graph = here().graph;
    const alice = await graph.addNode({
      labels: ["Person", "Admin"],
      properties: { name: "Alice", age: 31, nick: null },
    });
    const made = { id: alice, labels: ["Admin", "Person"], properties: { age: 31n, name: "Alice" } };
    const sorted = async () => {
      const node = await graph.getNode(alice);
      return node && { ...node, labels: node.labels.toSorted() };
    };
    assert.deepEqual(await sorted(), made);

    await graph.setProperties(alice, { age: 32, name: null, city: "Oslo" });
    await graph.setProperties(alice, {});
    await graph.removeLabels(alice, ["Admin", "Robot"]);
    await graph.addLabels(alice, ["Person", "Mayor", "Skier"]);
    assert.deepEqual(await sorted(), {
      id: alice,
      labels: ["Mayor", "Person", "Skier"],
      properties: { age: 32n, city: "Oslo" },
    });
    const beside = await graph.addNode({ near: [alice] });
    assert.equal(NodeId.partition(beside), NodeId.partition(alice));
    assert.deepEqual(await graph.getNode(beside), { id: beside, labels: [], properties: {} });

    const { rows } = await here().gql("MATCH (m:Mayor) RETURN m.city AS city");
    assert.deepEqual(rows, [{ city: "Oslo" }], "a query sees the same");

    assert.equal(await graph.removeNode(alice), true);
    assert.equal(await graph.removeNode(alice), false);
    assert.equal(await graph.getNode(alice), undefined);
    const nodes = await graph.getNodes([beside, alice, beside]);
    assert.deepEqual(nodes.map((found) => found?.id), [beside, undefined, beside]);
    const gone = failing("node-not-found");
    await assert.rejects(graph.setProperties(alice, { age: 1 }), gone);
    await assert.rejects(graph.addLabels(alice, ["Person"]), gone);
    await assert.rejects(graph.removeLabels(alice, ["Person"]), gone);
    await assert.rejects(graph.addEdge(beside, alice, "FOLLOWS"), gone);
    await assert.rejects(graph.addLabels(beside, [""]), failing("invalid-argument"));
  });

  test(`${kind}: edges lead where they were added`, async () => {
    const graph = here().graph;
    const [alice, bob, carol] = (await people(graph, 3)) as [NodeId, NodeId, NodeId];
    await graph.addEdge(alice, bob, "FOLLOWS", { since: 2020 });
    await graph.addEdge(alice, bob, "FOLLOWS", { since: 2024 });
    await graph.addEdge(alice, carol, "FOLLOWS");
    await graph.addEdge(carol, alice, "KNOWS");
    const follows = await graph.neighbors(alice, FOLLOWS);
    assert.deepEqual(ascending(follows), ascending([bob, bob, carol]));
    assert.deepEqual(await graph.neighbors(carol, { ...FOLLOWS, direction: "in" }), [alice]);
    assert.deepEqual(await graph.neighbors(carol), [alice]);
    assert.deepEqual(await graph.neighbors(carol, { direction: "both" }), [alice, alice]);
    assert.deepEqual(await graph.neighbors(bob), []);
    assert.equal(await graph.degree(alice), 3);
    assert.equal(await graph.degree(alice, { direction: "both" }), 4);
    assert.equal(await graph.degree(bob, { direction: "out" }), 0);

    const since = ({ properties }: Edge) => Number(properties["since"] ?? 0);
    const edges = (await graph.edges(alice, FOLLOWS)).toSorted((a, b) => since(a) - since(b));
    const edge = (to: NodeId, properties: Edge["properties"]) =>
      ({ label: "FOLLOWS", from: alice, to, properties });
    const all = [edge(carol, {}), edge(bob, { since: 2020n }), edge(bob, { since: 2024n })];
    assert.deepEqual(edges, all);
    assert.deepEqual(await graph.edges(carol, { ...FOLLOWS, direction: "in" }), [edge(carol, {})]);

    assert.equal(await graph.hasEdge(alice, bob, "FOLLOWS"), true);
    assert.equal(await graph.hasEdge(bob, alice, "FOLLOWS"), false);
    assert.equal(await graph.hasEdge(alice, bob, "KNOWS"), false);
    assert.equal(await graph.removeEdges(alice, bob, "FOLLOWS"), 2);
    assert.equal(await graph.removeEdges(alice, bob, "FOLLOWS"), 0);
    const acyclic = { acyclic: true };
    await graph.addEdge(alice, bob, "LEADS", { since: 1 }, acyclic);
    await graph.addEdge(bob, carol, "LEADS", {}, acyclic);
    const cyclic = failing("constraint-violation");
    await assert.rejects(graph.addEdge(carol, alice, "LEADS", {}, acyclic), cyclic);
    await assert.rejects(graph.addEdge(bob, bob, "LEADS", {}, acyclic), cyclic);
    assert.deepEqual(await graph.neighbors(carol, { label: "LEADS" }), []);
    await graph.addEdge(carol, bob, "LEADS");
    const [led] = await graph.edges(alice, { label: "LEADS" });
    assert.deepEqual(led?.properties, { since: 1n });
    assert.equal(await graph.removeEdges(alice, bob, "LEADS"), 1);

    const again = await graph.addNode({ labels: ["Twin"], properties: { nick: "Al", nth: 9 } });
    await graph.addEdge(carol, again, "KNOWS", { since: 3 });
    assert.equal(await graph.mergeNodes(alice, again), true);
    assert.equal(await graph.mergeNodes(alice, again), false);
    const merged = await graph.getNode(alice);
    assert.equal(merged?.properties.nick, "Al");
    assert.equal(merged?.properties.nth, 0n);
    const known = await graph.edges(alice, { label: "KNOWS", direction: "in" });
    const told = known.toSorted((a, b) => since(a) - since(b));
    assert.deepEqual(told.map(({ from }) => from), [carol, carol]);
    assert.deepEqual(told.map(({ properties }) => properties), [{}, { since: 3n }]);
    assert.equal(await graph.removeNode(carol), true);
    assert.deepEqual(await graph.neighbors(alice, { direction: "both" }), []);
    assert.deepEqual(await graph.neighbors(carol), []);
  });

  test(`${kind}: a node with too many edges to go at once goes too`, async () => {
    const graph = here().graph;
    const [hub] = (await people(graph, 1)) as [NodeId];
    const many = Array.from({ length: 5500 }, (_, nth) => nth);
    const crowd =
      "MATCH (hub) WHERE ELEMENT_ID(hub) = $hub FOR nth IN $many INSERT (hub)<-[:LIKES]-(:Fan)";
    for (let more = 0; more < 3; more += 1) {
      await here().gql(crowd, { hub, many });
    }
    assert.equal(await graph.degree(hub, { direction: "in" }), 16_500);
    assert.equal(await graph.removeNode(hub), true);
    assert.equal(await graph.removeNode(hub), false);
    const left = "MATCH (:Fan)-[e]->() RETURN COUNT(*) AS likes";
    assert.deepEqual((await here().gql(left)).rows, [{ likes: 0n }]);
  });

  test(`${kind}: the rest of a graph is not in a part of it`, async () => {
    const { graph } = here();
    const named = (name: string, open: boolean) =>
      graph.addNode({ labels: ["Member"], properties: { name, open, age: name.length } });
    const [ann, bob, carol] = await Promise.all([
      named("Ann", true),
      named("Bobby", false),
      named("Carol", true),
    ]);
    for (const [from, to] of [[ann, bob], [bob, carol], [ann, carol]] as const) {
      await graph.addEdge(from, to, "FOLLOWS", { since: 2020 });
    }
    await graph.addEdge(ann, carol, "BLOCKS");

    const open = graph.subGraph({ nodes: { Member: { open: true } }, edges: ["FOLLOWS"] });
    assert.deepEqual(await open.neighbors(ann), [carol]);
    assert.equal(await open.getNode(bob), undefined);
    assert.equal(await open.hasEdge(ann, carol, "BLOCKS"), false);
    assert.equal(await open.snapshot().degree(carol, { direction: "in" }), 1);
    const count = "MATCH (m:Member) RETURN COUNT(*) AS members";
    assert.deepEqual((await open.gql(count)).rows, [{ members: 2n }]);
    const long = open.subGraph({ nodes: { Member: { age: { gt: 3, lte: 5 }, name: { ne: "Eve" } } } });
    assert.deepEqual((await long.gql(count)).rows, [{ members: 1n }]);
    assert.equal(await graph.subGraph({ nodes: [] }).getNode(ann), undefined);

    await open.setProperties(ann, { name: "Anne" });
    const outside = failing("constraint-violation");
    await assert.rejects(open.setProperties(ann, { open: false }), outside);
    await assert.rejects(open.addNode({ labels: ["Member"] }), outside);
    await assert.rejects(open.addEdge(ann, carol, "BLOCKS"), outside);
    await assert.rejects(open.addEdge(ann, bob, "FOLLOWS"), failing("node-not-found"));
    assert.equal(await open.removeNode(bob), false);

    const wrong = { Member: { age: { above: 3 } } } as unknown as { Member: { age: number } };
    assert.throws(() => graph.subGraph({ nodes: wrong }), /above is no comparison/);
  });

  test(`${kind}: a snapshot sees one moment`, async () => {
    const graph = here().graph;
    const [a, b, c, d] = (await people(graph, 4)) as [NodeId, NodeId, NodeId, NodeId];
    for (const [from, to] of [[a, b], [a, c], [b, d], [c, d]] as const) {
      await graph.addEdge(from, to, "FOLLOWS");
    }
    const then = graph.snapshot();
    // Once read, the shard is past the snapshot's moment.
    assert.deepEqual(await then.neighbors(d), []);
    await graph.addEdge(d, a, "FOLLOWS");
    await graph.setProperties(b, { nth: 9 });
    assert.deepEqual(await then.neighbors(d), []);
    assert.deepEqual((await then.getNode(b))?.properties, { nth: 1n });
    const nth = "MATCH (n) WHERE element_id(n) = $b RETURN n.nth AS nth";
    assert.deepEqual((await then.gql(nth, { b })).rows, [{ nth: 1n }]);
    assert.deepEqual((await graph.snapshot().gql(nth, { b })).rows, [{ nth: 9n }]);
    await assert.rejects(then.gql("INSERT (:Person)"), failing("invalid-argument"));
    assert.deepEqual(await then.traverse([a], [FOLLOWS, FOLLOWS]), [d]);
    assert.deepEqual(await then.traverse([a], [FOLLOWS, {}, FOLLOWS]), []);
    assert.deepEqual(await then.traverse([a], []), [a]);
    const back = await then.traverse([d], [{ direction: "in" }]);
    assert.deepEqual(ascending(back), ascending([b, c]));
    assert.deepEqual(await graph.traverse([a], [FOLLOWS, FOLLOWS, FOLLOWS]), [a]);
    const path = await graph.shortestPath(d, b, FOLLOWS);
    assert.deepEqual(path?.nodes.map(({ id }) => id), [d, a, b]);
    assert.deepEqual(path?.edges.map(({ label }) => label), ["FOLLOWS", "FOLLOWS"]);
    assert.equal(await then.shortestPath(d, b, FOLLOWS), undefined);
    const short = await then.shortestPath(d, b, { direction: "both" });
    assert.deepEqual(short?.nodes.map(({ id }) => id), [d, b]);
  });
}

test("what a program keeps about a node is a map of them", async () => {
  const names = defineMap("names", t.nodeId, t.text);
  const plain = spaces.plain as Space;
  const alice = await plain.graph.addNode();
  await plain.put(names, alice, "Alice");
  assert.deepEqual(await plain.range(names), [[alice, "Alice"]]);
});

test("a graph cannot be read once the client left", async () => {
  const brief = await connect(node.url, { keyDir: node.client });
  const graph = (await brief.space()).graph;
  const then = graph.snapshot();
  brief.close();
  await assert.rejects(graph.addNode(), failing("closed"));
  await assert.rejects(then.traverse([], []), failing("closed"));
  assert.throws(() => graph.snapshot(), failing("closed"));
});
