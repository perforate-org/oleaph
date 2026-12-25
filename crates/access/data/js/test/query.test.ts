// The values and the results of queries as bytes, and as they are written.

import assert from "node:assert/strict";
import { test } from "node:test";

import {
  Decimal,
  DecodeError,
  Json,
  NodeId,
  type QueryParameter,
  t,
  type TemporalParts,
  TemporalValue,
  Uuid,
} from "../src/index.ts";
import { asks, putRecord, Reader, readResult, readValue, Writer } from "../src/wire.ts";

const bytes = (...held: number[]) => Uint8Array.from(held);

test("bytes lie after their length, however many there are", () => {
  const long = new Uint8Array(1000).fill(7);
  const { frame } = new Writer().bytes(bytes(1, 2)).byte(9).bytes(long);
  assert.deepEqual(frame.subarray(0, 7), bytes(2, 0, 0, 0, 1, 2, 9));
  // Read from the middle of a larger buffer, as Node hands small ones over.
  const apart = Buffer.concat([bytes(5), new Writer().bytes(bytes(1, 2)).bytes(long).frame]);
  const read = new Reader(apart.subarray(1));
  assert.deepEqual(read.bytes(), bytes(1, 2));
  assert.deepEqual(read.bytes(), long);
  assert.equal(read.more, false);
});

test("a node crosses as 64 bits, whichever half is large", () => {
  for (const node of [NodeId.at(0, 0), NodeId.at(7, 42), NodeId.at(2 ** 16 - 1, 2 ** 32 - 1)]) {
    assert.equal(new Reader(new Writer().node(node).frame).node(), node);
  }
  assert.deepEqual(new Writer().node(NodeId.at(7, 42)).frame, bytes(42, 0, 0, 0, 7, 0, 0, 0));
});

test("a value is read as it was laid out", () => {
  const given: { [name: string]: QueryParameter } = {
    nothing: null,
    text: "h\u00e9llo",
    zero: -0,
    wide: -(1n << 127n),
    price: new Decimal(-1250n, 2),
    id: Uuid.parse("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
    list: [1n, "two", [false]],
    record: { a: 1n, b: { c: null } },
    zoned: new TemporalValue({ kind: "zoned-datetime", seconds: 5n, nanos: 1, offset: -3600 }),
  };
  const read = new Reader(putRecord(new Writer(), given).frame);
  assert.deepEqual(readValue(read), given);
  assert.equal(read.next, undefined);
});

test("a query lies as its text, then a record of its parameters", () => {
  const { frame } = asks.gql("", {});
  assert.deepEqual([...frame], [0, 0, 0, 0, 0, 30, 0, 0, 0, 0]);
  assert.deepEqual([...asks.sql("", []).frame], [14, 0, 0, 0, 0, 28, 0, 0, 0, 0]);
});

test("edges are taken one of three ways", () => {
  const node = NodeId.at(0, 7);
  const ways = (["out", "in", "both"] as const).map(
    (direction) => asks.degree(node, { direction }).frame[13],
  );
  assert.deepEqual(ways, [0, 1, 2]);
  assert.throws(() => asks.degree(node, { direction: "outgoing" as never }), TypeError);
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
  assert.throws(() => read(1, 99), DecodeError);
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

test("a UUID is written as it is read, in lower case", () => {
  const text = "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11";
  const uuid = Uuid.parse(text.toUpperCase());
  assert.equal(`${uuid}`, text);
  assert.equal(JSON.stringify({ uuid }), `{"uuid":"${text}"}`);
  assert.deepEqual([...uuid.toBytes().slice(0, 3)], [0xa0, 0xee, 0xbc]);
  assert.ok(Uuid.fromBytes(uuid.toBytes()).equals(uuid));
  assert.ok(!uuid.equals(Uuid.fromBytes(new Uint8Array(16))));
  assert.equal(t.uuid.read(uuid), uuid);
  assert.throws(() => t.uuid.read(text), DecodeError);
  assert.throws(() => t.record({}).read(uuid), DecodeError);
  for (const other of ["", text.slice(1), `${text}0`, text.replaceAll("-", "")]) {
    assert.throws(() => Uuid.parse(other), RangeError);
  }
  assert.throws(() => Uuid.fromBytes(new Uint8Array(15)), RangeError);
});

test("a JSON document lies as the server keeps it, and is read as JSON.parse has it", () => {
  const laid = (value: unknown) => {
    const { frame } = putRecord(new Writer(), { d: new Json(value) });
    const read = new Reader(frame);
    assert.deepEqual(readValue(read), { d: JSON.parse(JSON.stringify(value)) });
    assert.equal(read.next, undefined);
    // After the record's tag, its one field's name, the value's tag and its length.
    assert.equal(frame[10], 39);
    return [...frame.subarray(15)];
  };
  assert.deepEqual(laid(null), [0x00]);
  assert.deepEqual(laid([true, false, "h\u00e9"]), [0x66, 0x02, 0x01, 0x35, 104, 0xc3, 0xa9]);
  assert.deepEqual(laid([0, -0, 1, -1, 127, 128, -128, -129]).slice(2), [
    0x03, 0x03, 0x13, 1, 0x13, 255, 0x13, 127, 0x23, 128, 0, 0x13, 128, 0x23, 127, 255,
  ]);
  assert.deepEqual(laid(0.5), [0x34, 48, 46, 53]);
  assert.deepEqual(laid(-(2 ** 52)), [0x73, 0, 0, 0, 0, 0, 0, 240]);
  assert.deepEqual(laid(2 ** 63), [0xc4, 19, ...Buffer.from("9223372036854776000")]);
  assert.deepEqual(laid(1e21), [0x54, ...Buffer.from("1e+21")]);
  // The shorter key first, then by the bytes of their UTF-8.
  assert.deepEqual(laid({ bb: 1, b: 2, a: 3, ab: null }), [
    0xc7, 17, 0x15, 97, 0x13, 3, 0x15, 98, 0x13, 2, 0x25, 97, 98, 0x00, 0x25, 98, 98, 0x13, 1,
  ]);
  assert.deepEqual(laid("x".repeat(11)).slice(0, 2), [0xb5, 120]);
  assert.deepEqual(laid("x".repeat(255)).slice(0, 3), [0xc5, 255, 120]);
  assert.deepEqual(laid("x".repeat(256)).slice(0, 4), [0xd5, 0, 1, 120]);
  assert.deepEqual(laid("x".repeat(2 ** 16)).slice(0, 6), [0xe5, 0, 0, 1, 0, 120]);
  assert.deepEqual(laid(JSON.parse('{"__proto__": 1}')).slice(-1), [1]);
});

test("a document is given to a query as JSON.stringify keeps it", () => {
  const at = new Date(0);
  assert.deepEqual(new Json({ at, none: undefined }).value, { at: "1970-01-01T00:00:00.000Z" });
  assert.equal(JSON.stringify([new Json({ a: 1 })]), '[{"a":1}]');
  assert.throws(() => new Json(undefined), TypeError);
  const typed: readonly string[] = t.json<readonly string[]>().read(["a"]);
  assert.deepEqual(typed, ["a"]);
});

test("a JSON document of a kind unknown here or cut short fails", () => {
  for (const held of [[], [0x08], [0x15], [0xc5], [0xd5, 1]]) {
    const frame = new Writer().byte(39).bytes(Uint8Array.from(held)).frame;
    assert.throws(() => readValue(new Reader(frame)), DecodeError);
  }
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

test("a datetime is laid in 8 bytes, or in 12 where they do not reach it", () => {
  for (const [seconds, nanos, bytes] of [
    [0n, 0, 8],
    [-1n, 999_999_999, 8],
    [9_223_372_036n, 854_775_807, 8],
    [9_223_372_036n, 854_775_808, 12],
    [-9_223_372_037n, 145_224_192, 8],
    [-9_223_372_037n, 145_224_191, 12],
    [253_402_300_799n, 999_999_999, 12],
  ] as const) {
    for (const [parts, near, far, zone] of [
      [{ kind: "datetime", seconds, nanos }, 35, 23, 0],
      [{ kind: "local-datetime", seconds, nanos }, 36, 24, 0],
      [{ kind: "zoned-datetime", seconds, nanos, offset: -3600 }, 37, 25, 4],
    ] satisfies Array<[TemporalParts, number, number, number]>) {
      const value = new TemporalValue(parts);
      // Past the record's tag, count and one name.
      const laid = putRecord(new Writer(), { t: value }).frame.subarray(10);
      assert.deepEqual([laid[0], laid.length], [bytes === 8 ? near : far, 1 + bytes + zone]);
      assert.deepEqual(readValue(new Reader(laid)), value);
    }
  }
  const whole = new TemporalValue({ kind: "datetime", seconds: 0n, nanos: 1_000_000_000 });
  assert.throws(() => putRecord(new Writer(), { t: whole }), RangeError);
});

test("a row is read as the shape it is given, or fails naming the column", () => {
  const frame = new Writer().unsigned(1).text("name").unsigned(1);
  const result = readResult(new Reader(frame.byte(18).text("Alice").frame));
  assert.deepEqual(result.as({ name: t.text }), [{ name: "Alice" }]);
  const wrong = (error: unknown) => error instanceof DecodeError && error.message.startsWith("name: ");
  assert.throws(() => result.as({ name: t.number }), wrong);
});
