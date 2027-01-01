// What an answer has of a graph, and where each node of it is drawn.
import type { Row } from "./api";

/** How many nodes are drawn at most: with more, the edges hide each other. */
export const MOST_NODES = 300;
/** How many neighbours a node is expanded by at a time. */
export const EACH_TIME = 25;
/** How strongly the middle pulls, so that all that push each other away fill the drawing. */
const MIDDLE = 2.5;
/** How strongly an edge pulls, against the middle. */
const PULLS = 4;
/** How much of what pulls a node it follows in a round: all of it would have it swing. */
const YIELDS = 0.2;
/** How wide and high the drawing is before it is fitted to its place. */
const SIDE = 1000;

/** A node, as the node that answers writes it. An id of an end that nobody showed has no labels. */
export interface Node {
  readonly id: number;
  readonly labels: readonly string[];
  readonly properties: Properties;
}

export interface Edge {
  readonly label: string;
  readonly from: number;
  readonly to: number;
  readonly properties: Properties;
}

export type Properties = { readonly [name: string]: unknown };

/** Nodes and the edges between them, each once. */
export interface Graph {
  readonly nodes: readonly Node[];
  readonly edges: readonly Edge[];
}

export const EMPTY: Graph = { nodes: [], edges: [] };

type Fields = { readonly [name: string]: unknown };

const isFields = (value: unknown): value is Fields =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const has = (value: Fields, names: readonly string[]) =>
  Object.keys(value).length === names.length && names.every((name) => name in value);

const isNode = (value: Fields): value is Fields & Node =>
  has(value, ["id", "labels", "properties"]) && typeof value.id === "number" && Array.isArray(value.labels);

const isEdge = (value: Fields): value is Fields & Edge =>
  has(value, ["label", "from", "to", "properties"]) && typeof value.from === "number" && typeof value.to === "number";

/** What tells an edge from others: nothing does, where two between the same ends are alike. */
const keyOf = (edge: Edge) => JSON.stringify([edge.from, edge.label, edge.to, edge.properties]);

/** What `rows` have of a graph, however deep in lists, records and paths it is. */
export function graphOf(rows: readonly Row[]): Graph {
  const nodes: Node[] = [];
  const edges: Edge[] = [];
  const look = (value: unknown) => {
    if (Array.isArray(value)) {
      value.forEach(look);
    } else if (isFields(value)) {
      if (isNode(value)) {
        nodes.push(value);
      } else if (isEdge(value)) {
        edges.push(value);
      } else {
        Object.values(value).forEach(look);
      }
    }
  };
  rows.forEach(look);
  return joined(EMPTY, { nodes, edges });
}

/** Whether nothing is known of a node but that an edge ends there. */
const isBare = ({ labels, properties }: Node) => labels.length === 0 && Object.keys(properties).length === 0;

/** `graph` and `more`, with the ends of every edge. */
export function joined(graph: Graph, more: Graph): Graph {
  const nodes = new Map(graph.nodes.map((node) => [node.id, node]));
  for (const node of more.nodes) {
    if (!nodes.has(node.id) || !isBare(node)) {
      nodes.set(node.id, node);
    }
  }
  const edges = new Map([...graph.edges, ...more.edges].map((edge) => [keyOf(edge), edge]));
  for (const { from, to } of edges.values()) {
    for (const id of [from, to]) {
      if (!nodes.has(id)) {
        nodes.set(id, { id, labels: [], properties: {} });
      }
    }
  }
  return { nodes: [...nodes.values()], edges: [...edges.values()] };
}

/** The first nodes of `graph`, as many as are drawn, and the edges between them. */
export function drawn(graph: Graph): Graph {
  const nodes = graph.nodes.slice(0, MOST_NODES);
  const ids = new Set(nodes.map(({ id }) => id));
  return { nodes, edges: graph.edges.filter(({ from, to }) => ids.has(from) && ids.has(to)) };
}

/** The properties that say best what a node is, the best first. */
const NAMES = ["name", "title", "label", "email", "slug"];

/** What `node` is called in a drawing. */
export function captionOf({ id, labels, properties }: Node): string {
  const named = NAMES.map((name) => properties[name]).find((value) => typeof value === "string" && value !== "");
  const caption = named ?? Object.values(properties).find((value) => typeof value === "string" && value !== "");
  return typeof caption === "string" ? caption : `${labels[0] ?? "Node"} ${id}`;
}

/** `value` as a cell of a table says it. */
export function worded(value: unknown): string {
  if (value === null) {
    return "NULL";
  }
  return typeof value === "string" ? value : JSON.stringify(value);
}

export interface Spot {
  readonly x: number;
  readonly y: number;
}

/** Where each node is, from 0 to 1, by its id. */
export type Spots = ReadonlyMap<number, Spot>;

/**
 * Places the nodes of `graph` so that edges pull their ends together and all
 * nodes push each other away (Fruchterman and Reingold, 1991), while what
 * pulls them to the middle keeps those without edges from drifting off. Those
 * that `before` has stay where they are, so that what an operator looks at does not move.
 */
export function placed(graph: Graph, before: Spots = new Map()): Spots {
  const { nodes, edges } = graph;
  const near = new Map<number, number[]>();
  for (const { from, to } of edges) {
    near.set(from, [...(near.get(from) ?? []), to]);
    near.set(to, [...(near.get(to) ?? []), from]);
  }
  const points = nodes.map(({ id }, at) => {
    const held = before.get(id);
    if (held !== undefined) {
      return { id, x: held.x * SIDE, y: held.y * SIDE, held: true };
    }
    // Next to a neighbour that is there, or on a spiral, where no two meet.
    const beside = (near.get(id) ?? []).map((other) => before.get(other)).find((spot) => spot !== undefined);
    const turn = at * 2.399963;
    const far = beside === undefined ? (SIDE / 2) * Math.sqrt((at + 0.5) / nodes.length) : SIDE / 12;
    const { x, y } = beside ?? { x: 0.5, y: 0.5 };
    return { id, x: x * SIDE + far * Math.cos(turn), y: y * SIDE + far * Math.sin(turn), held: false };
  });
  const at = new Map(points.map((point, index) => [point.id, index]));
  const apart = 0.8 * SIDE / Math.sqrt(Math.max(nodes.length, 1));
  const rounds = nodes.length > 100 ? 80 : 200;
  for (let round = 0; round < rounds; round += 1) {
    const moves = points.map(({ x, y }) => ({ x: MIDDLE * (SIDE / 2 - x), y: MIDDLE * (SIDE / 2 - y) }));
    const push = (one: number, other: number, force: (far: number) => number) => {
      const [a, b] = [points[one], points[other]];
      const [dx, dy] = [a.x - b.x, a.y - b.y];
      const far = Math.max(Math.hypot(dx, dy), 0.01);
      const by = force(far) / far;
      moves[one].x += dx * by;
      moves[one].y += dy * by;
      moves[other].x -= dx * by;
      moves[other].y -= dy * by;
    };
    for (let one = 0; one < points.length; one += 1) {
      for (let other = one + 1; other < points.length; other += 1) {
        push(one, other, (far) => (apart * apart) / far);
      }
    }
    for (const { from, to } of edges) {
      const [one, other] = [at.get(from), at.get(to)];
      if (one !== undefined && other !== undefined && one !== other) {
        push(one, other, (far) => (-PULLS * far * far) / apart);
      }
    }
    // Each round moves them less than the one before.
    const most = (SIDE / 10) * (1 - round / rounds);
    points.forEach((point, index) => {
      if (!point.held) {
        const { x, y } = moves[index];
        const far = Math.max(Math.hypot(x, y), 0.01);
        const by = Math.min(far * YIELDS, most) / far;
        point.x += x * by;
        point.y += y * by;
      }
    });
  }
  return new Map(points.map(({ id, x, y }) => [id, { x: x / SIDE, y: y / SIDE }]));
}

/** `spots` as they fill a place of `width` by `height` with `margin` around them. */
export function fitted(spots: Spots, { width, height }: { width: number; height: number }, margin: number): Spots {
  const all = [...spots.values()];
  const span = (values: number[], room: number) => {
    const [low, high] = values.reduce(([min, max], value) => [Math.min(min, value), Math.max(max, value)], [Infinity, -Infinity]);
    const scale = Math.max(room - 2 * margin, 0) / (high - low);
    // What is all in one line stands in the middle.
    return (value: number) => (high - low < 1e-6 ? room / 2 : margin + (value - low) * scale);
  };
  const across = span(all.map(({ x }) => x), width);
  const down = span(all.map(({ y }) => y), height);
  return new Map([...spots].map(([id, { x, y }]) => [id, { x: across(x), y: down(y) }]));
}

/** How near two lines of small text may come to each other, and how far apart the points of one are taken. */
const NEAR = 11;
const STEP = 8;

/** Points along a line of text that is `wide`, around `middle`, in the direction `along`. */
export function textAt(middle: Spot, wide: number, along: Spot = { x: 1, y: 0 }): Spot[] {
  const count = Math.max(Math.ceil(wide / STEP), 1);
  return Array.from({ length: count + 1 }, (_, at) => {
    const by = (at / count - 0.5) * wide;
    return { x: middle.x + along.x * by, y: middle.y + along.y * by };
  });
}

/**
 * The middle of a text that is `wide`, along the line from `a` to `b`: as near to the middle of the
 * line as it meets none of `taken`, which has it from then on. Undefined where there is no room.
 */
export function roomAlong([a, b]: readonly [Spot, Spot], wide: number, taken: Spot[]): Spot | undefined {
  const far = Math.hypot(b.x - a.x, b.y - a.y);
  const along = { x: (b.x - a.x) / far, y: (b.y - a.y) / far };
  const spare = (far - wide) / 2;
  for (const by of [0, -0.3, 0.3, -0.6, 0.6].map((part) => part * spare)) {
    const middle = { x: (a.x + b.x) / 2 + along.x * by, y: (a.y + b.y) / 2 + along.y * by };
    const points = textAt(middle, wide, along);
    if (points.every((one) => taken.every((other) => Math.hypot(one.x - other.x, one.y - other.y) >= NEAR))) {
      taken.push(...points);
      return middle;
    }
  }
  return undefined;
}

/** `name` as GQL writes a name, whatever is in it. */
export const quoted = (name: string) => `\`${name.replaceAll("`", "``")}\``;

/** What asks for the first nodes that carry `label`. */
export const labelled = (label: string) => `MATCH (n:${quoted(label)})\nRETURN n\nLIMIT ${EACH_TIME}`;

/** What asks for neighbours of the node `$id` by edges of `label`, or by any, after the first `$skip`. */
export const neighbours = (label: string | null) =>
  `MATCH (a)-[e${label === null ? "" : `:${quoted(label)}`}]-(b) WHERE ELEMENT_ID(a) = $id ` +
  `RETURN e, b OFFSET $skip LIMIT ${EACH_TIME}`;
