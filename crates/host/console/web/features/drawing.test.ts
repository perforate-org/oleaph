import { expect, test } from "nsh/test";

import { captionOf, drawn, EMPTY, fitted, graphOf, joined, labelled, MOST_NODES, neighbours, placed, roomAlong, textAt, worded } from "./drawing";

const node = (id: number, properties = {}) => ({ id, labels: ["Person"], properties });
const knows = (from: number, to: number, properties = {}) => ({ label: "KNOWS", from, to, properties });

test("a graph is found in paths, lists and records, and each thing once", () => {
  const path = { nodes: [node(1), node(2)], edges: [knows(1, 2)] };
  const found = graphOf([[path, "text", null], [[node(2)], { of: node(3) }]]);
  expect(found.nodes.map(({ id }) => id)).toEqual([1, 2, 3]);
  expect(found.edges).toEqual([knows(1, 2)]);
  expect(graphOf([[1, "a", { id: 1, labels: "x", properties: {} }]])).toEqual(EMPTY);
});

test("an edge has both ends, though the answer shows none", () => {
  const found = graphOf([[knows(1, 2, { since: 2020 })], [knows(1, 2, { since: 2021 })]]);
  expect(found.nodes).toEqual([1, 2].map((id) => ({ id, labels: [], properties: {} })));
  expect(found.edges.length).toBe(2);
  const more = joined(found, graphOf([[node(2)]]));
  expect(more.nodes.map(({ labels }) => labels.length)).toEqual([0, 1]);
  // What is known of a node stays known.
  expect(joined(more, found)).toEqual(more);
});

test("no more is drawn than can be told apart", () => {
  const nodes = Array.from({ length: MOST_NODES + 5 }, (_, id) => node(id));
  const { nodes: shown, edges } = drawn({ nodes, edges: [knows(0, 1), knows(0, MOST_NODES + 1)] });
  expect(shown.length).toBe(MOST_NODES);
  expect(edges).toEqual([knows(0, 1)]);
});

test("a node goes by its name, or else by what it has", () => {
  expect(captionOf(node(1, { city: "Rome", name: "Ada" }))).toBe("Ada");
  expect(captionOf(node(1, { age: 3, city: "Rome" }))).toBe("Rome");
  expect(captionOf(node(1, { name: "" }))).toBe("Person 1");
  expect(captionOf({ id: 4, labels: [], properties: {} })).toBe("Node 4");
});

test("neighbours are drawn closer than others, and what is there stays", () => {
  const graph = { nodes: [1, 2, 3, 4, 5, 6].map((id) => node(id)), edges: [knows(1, 2), knows(2, 3), knows(4, 5), knows(5, 6)] };
  const spots = placed(graph);
  const far = (one: number, other: number) => {
    const [a, b] = [spots.get(one), spots.get(other)];
    return Math.hypot((a?.x ?? 0) - (b?.x ?? 0), (a?.y ?? 0) - (b?.y ?? 0));
  };
  expect(far(1, 2)).toBeLessThan(far(1, 5));
  const more = placed(joined(graph, { nodes: [], edges: [knows(1, 7)] }), spots);
  expect(more.get(1)?.x).toBeCloseTo(spots.get(1)?.x ?? 0);
  expect(more.size).toBe(7);
  expect(placed(EMPTY).size).toBe(0);
});

test("nodes stand apart, those without edges too, also where one is expanded", () => {
  const closest = (spots: ReturnType<typeof placed>) => {
    const all = [...fitted(spots, { width: 600, height: 500 }, 48).values()];
    return Math.min(...all.flatMap((a, at) => all.slice(at + 1).map((b) => Math.hypot(a.x - b.x, a.y - b.y))));
  };
  const graph = { nodes: Array.from({ length: 10 }, (_, id) => node(id)), edges: [] };
  const spots = placed(graph);
  expect(closest(spots)).toBeGreaterThan(60);
  const edges = [knows(0, 1), knows(3, 0), knows(0, 11), knows(0, 12)];
  expect(closest(placed(joined(graph, { nodes: [], edges }), spots))).toBeGreaterThan(40);
});

test("a drawing fills its place", () => {
  const room = { width: 200, height: 100 };
  const spots = fitted(new Map([[1, { x: -1, y: 3 }], [2, { x: 1, y: 3 }]]), room, 10);
  expect([...spots.values()]).toEqual([{ x: 10, y: 50 }, { x: 190, y: 50 }]);
});

test("a text along a line keeps clear of the others", () => {
  const line = [{ x: 0, y: 0 }, { x: 200, y: 0 }] as const;
  const taken = textAt({ x: 100, y: 5 }, 20);
  expect(textAt({ x: 100, y: 5 }, 20)).toEqual([90, 96.66666666666667, 103.33333333333333, 110].map((x) => ({ x, y: 5 })));
  const first = roomAlong(line, 40, taken);
  expect(first).toEqual({ x: 52, y: 0 });
  // The same place is not given twice.
  expect(roomAlong(line, 40, taken)).toEqual({ x: 148, y: 0 });
  expect(roomAlong(line, 40, taken)).toBeUndefined();
  expect(roomAlong(line, 40, [])).toEqual({ x: 100, y: 0 });
});

test("a name is quoted, whatever is in it", () => {
  expect(labelled("a`b")).toContain("(n:`a``b`)");
  expect(neighbours(null)).toContain("[e]");
  expect(neighbours("KNOWS")).toContain("[e:`KNOWS`]");
});

test("a cell says what it holds", () => {
  expect([null, "a", 1, { a: [1] }].map(worded)).toEqual(["NULL", "a", "1", '{"a":[1]}']);
});
