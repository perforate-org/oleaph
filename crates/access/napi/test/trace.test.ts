import assert from "node:assert/strict";
import { after, before, beforeEach, test } from "node:test";

import { context, metrics, SpanKind, SpanStatusCode, trace } from "@opentelemetry/api";
import { AsyncLocalStorageContextManager } from "@opentelemetry/context-async-hooks";
import {
  AggregationTemporality,
  InMemoryMetricExporter,
  MeterProvider,
  PeriodicExportingMetricReader,
} from "@opentelemetry/sdk-metrics";
import {
  BasicTracerProvider,
  InMemorySpanExporter,
  type ReadableSpan,
  SimpleSpanProcessor,
} from "@opentelemetry/sdk-trace-base";

import { Batch, type Cluster, connect, defineMap, OleaphError, type Space, t } from "../ts/index.ts";
import { Node } from "./node.ts";

const colours = defineMap("colours", t.text, t.text);
const shades = defineMap("shades", t.text, t.i64);

const spans = new InMemorySpanExporter();
const durations = new InMemoryMetricExporter(AggregationTemporality.CUMULATIVE);
const meters = new MeterProvider({
  readers: [new PeriodicExportingMetricReader({ exporter: durations, exportIntervalMillis: 3_600_000 })],
});

let node: Node;
let cluster: Cluster;
let db: Space;

before(async () => {
  context.setGlobalContextManager(new AsyncLocalStorageContextManager().enable());
  trace.setGlobalTracerProvider(
    new BasicTracerProvider({ spanProcessors: [new SimpleSpanProcessor(spans)] }),
  );
  metrics.setGlobalMeterProvider(meters);
  node = await Node.start();
  cluster = await connect(node.url, { keyDir: node.client, charters: [node.charter] });
  db = await cluster.space();
});

beforeEach(() => spans.reset());

after(async () => {
  cluster?.close();
  await meters.shutdown();
  await node?.[Symbol.asyncDispose]();
});

/** What `span` is called and says, but for what all of them say. */
function said(span: ReadableSpan): [string, object] {
  const {
    "db.system.name": system,
    "db.namespace": space,
    "db.operation.name": operation,
    ...rest
  } = span.attributes;
  assert.deepEqual([span.kind, system, space], [SpanKind.CLIENT, "oleaph", "default"]);
  assert.ok(span.name.startsWith(`${operation} `));
  return [span.name, rest];
}

test("a call is a span", async () => {
  await db.put(colours, "sky", "blue");
  await db.get(colours, "sky");
  await db.write(new Batch().put(colours, "sea", "green").put(colours, "sun", "red"));
  await db.gql("MATCH (c:Colour) WHERE c.name = 'secret' RETURN c.name LIMIT 3");
  await db.graph.getNode(await db.graph.addNode({ labels: ["Colour"] }));
  const collection = { "db.collection.name": "colours" };
  assert.deepEqual(spans.getFinishedSpans().map(said), [
    ["put colours", collection],
    ["get colours", collection],
    ["write default", { "db.operation.batch.size": 2 }],
    ["gql default", { "db.query.text": "MATCH (c:Colour) WHERE c.name = ? RETURN c.name LIMIT ?" }],
    ["addNode default", {}],
    ["getNodes default", {}],
  ]);
});

test("a failure tells its code alone", async () => {
  await db.put(colours, "night", "black");
  spans.reset();
  await assert.rejects(db.insert(colours, "night", "blue"), OleaphError);
  const [span, ...more] = spans.getFinishedSpans();
  assert.ok(span && more.length === 0);
  assert.deepEqual(span.status, { code: SpanStatusCode.ERROR });
  assert.deepEqual(span.events, []);
  const code = "already-exists";
  const failed = { "error.type": code, "db.response.status_code": code };
  assert.deepEqual(said(span), ["insert colours", { "db.collection.name": "colours", ...failed }]);
});

test("a transaction is a span with its calls inside", async () => {
  await db.transact(async (tx) => {
    tx.put(shades, "grey", ((await tx.get(shades, "grey")) ?? 0n) + 1n);
    await tx.range(shades);
  });
  const inside = spans.getFinishedSpans();
  const whole = inside.pop();
  assert.equal(whole?.name, "transact default");
  assert.equal(whole.parentSpanContext, undefined);
  const names = inside.map((span) => span.name);
  assert.deepEqual(names, ["getMany default", "range shades", "commit default"]);
  for (const span of inside) {
    assert.equal(span.parentSpanContext?.spanId, whole.spanContext().spanId);
  }
});

test("how long calls took is counted", async () => {
  await db.delete(shades, "white");
  await db.delete(shades, "black");
  await meters.forceFlush();
  const [metric] = durations.getMetrics().flatMap((read) => read.scopeMetrics.flatMap((of) => of.metrics));
  assert.equal(metric?.descriptor.name, "db.client.operation.duration");
  assert.equal(metric.descriptor.unit, "s");
  const point = metric.dataPoints.find((one) => one.attributes["db.operation.name"] === "delete");
  const value = point?.value as { count: number; sum: number };
  assert.equal(value.count, 2);
  assert.ok(value.sum > 0 && value.sum < 60);
});
