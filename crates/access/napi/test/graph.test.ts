import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import {
  Batch,
  type Cluster,
  type Code,
  connect,
  EdgeLabel,
  fixed,
  type Graph,
  keys,
  Map,
  type Namespace,
  NodeId,
  NodeLabel,
  OleaphError,
  Property,
  values,
} from "../ts/index.ts";
import { Node } from "./node.ts";

const PERSON = new NodeLabel(0);
const ADMIN = new NodeLabel(1);
const FOLLOWS = new EdgeLabel(0);
const RATED = new EdgeLabel(1, fixed.f32);
const AGE = new Property(0, fixed.u32);
const BALANCE = new Property(1, fixed.i64);

let node: Node;
let cluster: Cluster;
const spaces: Partial<Record<"plain" | "ledger", Namespace>> = {};

before(async () => {
  node = await Node.start();
  cluster = await connect({ dir: node.client, peers: [node.peer], charters: [node.charter] });
  [spaces.plain, spaces.ledger] = await Promise.all([
    cluster.namespace(),
    cluster.namespace("ledger"),
  ]);
});

after(async () => {
  cluster?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: Code) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

/** `count` new people, the first added first. */
async function people(graph: Graph, count: number): Promise<NodeId[]> {
  const added: NodeId[] = [];
  for (let at = 0; at < count; at += 1) {
    added.push(await graph.addNode({ labels: [PERSON] }));
  }
  return added;
}

const ascending = (nodes: readonly NodeId[]) => nodes.toSorted((a, b) => a - b);

for (const kind of ["plain", "ledger"] as const) {
  const here = () => spaces[kind] as Namespace;

  test(`${kind}: edges lead where they were added`, async () => {
    const graph = here().graph();
    const [alice, bob, carol] = (await people(graph, 3)) as [NodeId, NodeId, NodeId];
    await graph.addEdge(alice, bob, FOLLOWS);
    await graph.addEdge(alice, carol, FOLLOWS);
    await graph.addEdge(bob, carol, FOLLOWS);
    assert.deepEqual(ascending(await graph.neighbors(alice, FOLLOWS)), ascending([bob, carol]));
    const followers = await graph.neighborsDirected(carol, FOLLOWS, "incoming");
    assert.deepEqual(ascending(followers), ascending([alice, bob]));
    assert.equal(await graph.degree(carol, FOLLOWS, "incoming"), 2);
    assert.equal(await graph.containsEdge(alice, bob, FOLLOWS), true);
    assert.equal(await graph.containsEdge(bob, alice, FOLLOWS), false);
    assert.equal(await graph.removeEdge(alice, bob, FOLLOWS), true);
    assert.equal(await graph.removeEdge(alice, bob, FOLLOWS), false);
    await graph.removeNode(carol);
    assert.deepEqual(await graph.neighbors(bob, FOLLOWS), []);
    await assert.rejects(graph.neighbors(carol, FOLLOWS), failing("no-node"));
    await assert.rejects(graph.addEdge(alice, carol, FOLLOWS), failing("no-node"));
  });

  test(`${kind}: nodes and edges carry typed values`, async () => {
    const graph = here().graph();
    const [alice, bob] = (await people(graph, 2)) as [NodeId, NodeId];
    assert.equal(await graph.property(alice, AGE), undefined);
    await graph.setProperty(alice, AGE, 31);
    await graph.setProperty(alice, BALANCE, -5n);
    assert.equal(await graph.property(alice, AGE), 31);
    assert.equal(await graph.property(alice, BALANCE), -5n);
    const signed = new Property(AGE.id, fixed.i32);
    await assert.rejects(graph.property(alice, signed), failing("mistyped"));
    await assert.rejects(graph.setProperty(alice, signed, 1), failing("mistyped"));
    assert.equal(await graph.removeProperty(alice, AGE), 31);
    assert.equal(await graph.removeProperty(alice, AGE), undefined);

    await graph.addEdgeWithValue(alice, bob, RATED, 4.5);
    await graph.addEdgeWithValue(alice, bob, RATED, 0.5);
    const rated = await graph.edgesDirected(alice, RATED, "outgoing");
    assert.deepEqual(rated.toSorted((a, b) => a[1] - b[1]), [[bob, 0.5], [bob, 4.5]]);
    // The bytes of 0.5 are less.
    assert.equal(await graph.edgeValue(alice, bob, RATED), 0.5);
    assert.equal(await graph.edgeValue(bob, alice, RATED), undefined);
    const doubles = new EdgeLabel(RATED.id, fixed.f64);
    await assert.rejects(graph.edgeValue(alice, bob, doubles), failing("mistyped"));
  });

  test(`${kind}: nodes have labels`, async () => {
    const graph = here().graph();
    const alice = await graph.addNode({ labels: [ADMIN, PERSON] });
    assert.deepEqual(await graph.nodeLabels(alice), [PERSON, ADMIN]);
    assert.equal(await graph.removeNodeLabel(alice, ADMIN), true);
    assert.equal(await graph.removeNodeLabel(alice, ADMIN), false);
    assert.equal(await graph.hasNodeLabel(alice, ADMIN), false);
    assert.equal(await graph.addNodeLabel(alice, ADMIN), true);
    assert.equal(await graph.addNodeLabel(alice, ADMIN), false);
    const beside = await graph.addNode({ near: [alice] });
    assert.equal(NodeId.partition(beside), NodeId.partition(alice));
    assert.deepEqual(await graph.nodeLabels(beside), []);
  });

  test(`${kind}: a snapshot sees one moment`, async () => {
    const graph = here().graph();
    const [a, b, c, d] = (await people(graph, 4)) as [NodeId, NodeId, NodeId, NodeId];
    for (const [from, to] of [[a, b], [a, c], [b, d], [c, d]] as const) {
      await graph.addEdge(from, to, FOLLOWS);
    }
    await graph.setProperty(b, AGE, 40);
    const then = graph.snapshot();
    // Once read, the shard is past the snapshot's moment.
    assert.deepEqual(await then.neighbors(d, FOLLOWS), []);
    await graph.addEdge(d, a, FOLLOWS);
    await graph.setProperty(b, AGE, 41);
    const out = { label: FOLLOWS, direction: "outgoing" } as const;
    assert.deepEqual(await then.neighborsEach([b, d], FOLLOWS, "outgoing"), [[d], []]);
    assert.deepEqual(await then.neighborsEach([], FOLLOWS, "outgoing"), []);
    assert.deepEqual(await then.propertyEach([a, b], AGE), [undefined, 40]);
    assert.deepEqual(await then.commonNeighbors(b, c, FOLLOWS, "outgoing"), [d]);
    assert.deepEqual(await then.follow([a], [out, out]), [d]);
    assert.deepEqual(await then.follow([a], [out, out, out]), []);
    assert.deepEqual(await then.follow([a], []), [a]);
    assert.deepEqual(await graph.snapshot().follow([a], [out, out, out]), [a]);
  });
}

test("what a program keeps about a node is a map of them", async () => {
  const names = Map.named("names", keys.node, values.text);
  const plain = spaces.plain as Namespace;
  const alice = await plain.graph().addNode();
  await plain.write(new Batch().put(names, alice, "Alice"));
  assert.deepEqual(await plain.range(names), [[alice, "Alice"]]);
});

test("a graph's labels are numbers of 16 bits, and an edge's value has a type", async () => {
  assert.throws(() => new NodeLabel(-1), RangeError);
  assert.throws(() => new EdgeLabel(2 ** 16), RangeError);
  assert.throws(() => new Property(0.5, fixed.u8), RangeError);
  const graph = (spaces.plain as Namespace).graph();
  const [alice, bob] = (await people(graph, 2)) as [NodeId, NodeId];
  await assert.rejects(graph.addEdgeWithValue(alice, bob, FOLLOWS, undefined), TypeError);
});

test("a graph cannot be read once the client left", async () => {
  const brief = await connect({ dir: node.client, peers: [node.peer] });
  const graph = (await brief.namespace()).graph();
  const then = graph.snapshot();
  brief.close();
  await assert.rejects(graph.addNode(), failing("closed"));
  await assert.rejects(then.follow([], []), failing("closed"));
  assert.throws(() => graph.snapshot(), failing("closed"));
});
