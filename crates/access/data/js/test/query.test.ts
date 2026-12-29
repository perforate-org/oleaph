// The values and the results of queries as bytes, and as they are written.

import assert from "node:assert/strict";
import { test } from "node:test";

import {
  Decimal,
  DecodeError,
  Float,
  Json,
  NodeId,
  type QueryParameter,
  t,
  Temporal,
  Uuid,
  Cidr,
  Inet,
  ZonedTime,
} from "../src/index.ts";
import { asks, putRecord, Reader, readResult, readValue, Writer } from "../src/wire.ts";

const bytes = (...held: number[]) => Uint8Array.from(held);

/** `value` as a parameter lies, past the record's tag, count and one empty name. */
const laid = (value: QueryParameter) => putRecord(new Writer(), { "": value }).frame.subarray(9);
const reread = (value: QueryParameter) => readValue(new Reader(laid(value)));
/** Its type and text: `deepEqual` sees nothing of what a `Temporal` holds. */
const told = (value: unknown) => [Object.prototype.toString.call(value), String(value)];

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
    price: new Decimal(-125n, 1),
    id: Uuid.parse("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
    address: Inet.parse("10.1.2.3/8"),
    network: Cidr.parse("2001:db8::/32"),
    list: [1n, "two", [false]],
    record: { a: 1n, b: { c: null } },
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
  const column = [1, 0, 0, 0, 1, 0, 0, 0, 97, 0];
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

test("a decimal has the digits of its column", () => {
  const read = (scale: number, ...value: number[]) => {
    const frame = Uint8Array.of(1, 0, 0, 0, 1, 0, 0, 0, 97, scale, 1, 0, 0, 0, ...value);
    return String(readResult(new Reader(frame)).rows[0]?.["a"]);
  };
  assert.equal(read(2, ...laid(new Decimal(25n, 1))), "2.50");
  assert.equal(read(2, ...laid(new Decimal(0n))), "0.00");
  assert.equal(read(1, ...laid(new Decimal(-125n, 2))), "-1.25");
  assert.equal(read(38, ...laid(new Decimal(10n ** 38n - 1n))), `${"9".repeat(38)}.${"0".repeat(38)}`);
  assert.equal(read(2, ...laid(7)), "7");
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
  assert.throws(() => new Decimal(10n ** 38n), RangeError);
  assert.throws(() => new Decimal(1n, 39), RangeError);
  assert.equal(new Decimal(-(10n ** 38n) + 1n, 38).scale, 38);
  assert.equal(new Decimal(10n ** 39n, 2).units, 10n ** 39n, "37 digits are not zeros at the end");
});

test("the zeros at the end of a decimal are for show", () => {
  const [half, padded] = [Decimal.parse("2.5"), Decimal.parse("2.50")];
  assert.ok(half.equals(padded) && !half.equals(Decimal.parse("25")));
  assert.equal(`${padded}`, "2.50");
  // After the tag of a record, a count and a name without letters.
  const laid = (value: Decimal) => putRecord(new Writer(), { "": value }).frame.subarray(9);
  assert.deepEqual(laid(padded), bytes(17, 1, 25));
  assert.deepEqual(laid(Decimal.parse("0.00")), bytes(17, 0, 0));
  assert.deepEqual(laid(Decimal.parse("-0.00000256")), bytes(17, 0x8f, 8, 0, 1));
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

test("an address is written as PostgreSQL shows it", () => {
  for (const [written, shown] of [
    ["10.1.2.3", "10.1.2.3"],
    ["10.1.2.3/32", "10.1.2.3"],
    ["10.1.2.3/8", "10.1.2.3/8"],
    ["2001:DB8:0:0:1:0:0:1", "2001:db8::1:0:0:1"],
    ["2001:db8:0:1:1:1:1:1", "2001:db8:0:1:1:1:1:1"],
    ["1:0:0:2:0:0:0:3/0", "1:0:0:2::3/0"],
    ["10:0:0:0:0:0:0:0", "10::"],
    ["0:0:0:0:0:0:0:0", "::"],
    ["::1", "::1"],
    ["1::", "1::"],
    ["::ffff:1.2.3.4", "::ffff:1.2.3.4"],
    ["::1.2.3.4/96", "::102:304/96"],
    ["1:2:3:4:5:6:7::", "1:2:3:4:5:6:7:0"],
  ] as const) {
    assert.equal(Inet.parse(written).text, shown);
    assert.ok(Inet.parse(shown).equals(Inet.parse(written)));
  }
  assert.equal(Cidr.parse("10.1.2.3").text, "10.1.2.3/32");
  assert.equal(JSON.stringify([Cidr.parse("128.0.0.0/1")]), '["128.0.0.0/1"]');
  for (const other of ["", "10.1", "10.1.2.256", "10.1.2.3/33", "10.1.2.3/", "::1/129"]) {
    assert.throws(() => Inet.parse(other), RangeError, other);
  }
  for (const other of ["1::2::3", "1:2:3:4:5:6:7:8:9", "1:2:3:4:5:6:7", "1.2.3.4::", "::g"]) {
    assert.throws(() => Inet.parse(other), RangeError, other);
  }
  for (const other of ["10.1.2.3/31", "10.0.0.1/8", "::1/64"]) {
    assert.throws(() => Cidr.parse(other), RangeError, other);
  }
  assert.throws(() => new Inet(new Uint8Array(5)), RangeError);
  const [address, network] = [Inet.parse("::1"), Cidr.parse("::/0")];
  assert.equal(t.inet.read(address), address);
  assert.equal(t.cidr.read(network), network);
  assert.throws(() => t.inet.read(network), DecodeError);
  assert.throws(() => t.cidr.read(address), DecodeError);
  assert.throws(() => t.record({}).read(address), DecodeError);
  const laid = (value: QueryParameter) =>
    [...putRecord(new Writer(), { "": value }).frame.subarray(9)];
  assert.deepEqual(laid(Inet.parse("10.1.2.3/8")), [40, 8, 4, 10, 1, 2, 3]);
  assert.deepEqual(laid(network), [41, 0, 6, ...new Uint8Array(16)]);
  assert.throws(() => readValue(new Reader(bytes(40, 8, 5, 1))), RangeError);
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

test("a Float is a float whichever number it holds, and a plain number may be an integer", () => {
  assert.deepEqual([5, 5.5, new Float(5), new Float(5.5)].map((value) => laid(value)[0]), [5, 16, 16, 16]);
  assert.deepEqual([new Float(5), new Float(5.5)].map(reread), [5, 5.5]);
});

test("a date, a time or a duration is read as the type of Temporal it was", () => {
  for (const value of [
    Temporal.PlainDate.from("1969-12-31"),
    Temporal.PlainDate.from("2024-02-29"),
    Temporal.PlainDate.from("-271821-04-19"),
    Temporal.PlainDate.from("+275760-09-13"),
    Temporal.PlainTime.from("23:59:59.123456789"),
    Temporal.PlainDateTime.from("1969-12-31T23:59:59.999999999"),
    Temporal.PlainDateTime.from("9999-12-31T23:59:59.999999999"),
    Temporal.PlainDateTime.from("-271821-04-19T00:00:00.000000001"),
    Temporal.Instant.from("1969-12-31T23:59:59.5Z"),
    Temporal.Instant.from("-271821-04-20T00:00Z"),
    Temporal.Instant.from("+275760-09-13T00:00Z"),
    Temporal.ZonedDateTime.from("2026-12-24T18:30:00.000000001+09:00[+09:00]"),
    Temporal.ZonedDateTime.from("0001-01-01T00:00:00-03:30[-03:30]"),
    ZonedTime.from("01:02:03Z"),
    ZonedTime.from("01:02:03+00:00"),
    ZonedTime.from("01:02:03.5-03:30"),
    ZonedTime.from("23:59:59+00:00:01"),
    Temporal.Duration.from("PT0S"),
    Temporal.Duration.from("P14M"),
    Temporal.Duration.from("-P1MT25H1M1.001002003S"),
  ]) {
    assert.deepEqual(told(reread(value)), told(value));
  }
});

test("a query is given what it can keep of a date, a time or a duration", () => {
  const { from } = Temporal.ZonedDateTime;
  for (const [given, read] of [
    [new Date(-1500), "1969-12-31T23:59:58.5Z"],
    // The zone's offset then, but not its name.
    [from("2026-07-01T12:00[America/New_York]"), "2026-07-01T12:00:00-04:00[-04:00]"],
    [from("2026-07-01T12:00[UTC]"), "2026-07-01T12:00:00+00:00[+00:00]"],
    [Temporal.PlainDate.from("2026-12-25").withCalendar("gregory"), "2026-12-25"],
    [Temporal.Duration.from("P1Y2W3DT4H"), "P12MT412H"],
  ] as const) {
    assert.equal(String(reread(given)), read);
  }
  for (const value of [
    new Date(NaN),
    from("1900-01-01T00:00[Europe/Paris]"),
    Temporal.Duration.from({ years: 2 ** 31 }),
    Temporal.Duration.from({ hours: 2_562_048 }),
  ]) {
    assert.throws(() => laid(value), RangeError, String(value));
  }
  const month = Temporal.PlainYearMonth.from("2026-12") as never;
  assert.throws(() => laid(month), TypeError);
});

test("a Temporal of another making is taken too", () => {
  const { epochNanoseconds } = Temporal.Instant.from("2026-12-25T00:00Z");
  const other = { epochNanoseconds, [Symbol.toStringTag]: "Temporal.Instant" };
  assert.equal(String(reread(other as never)), "2026-12-25T00:00:00Z");
});

test("what Temporal does not hold fails as it is read", () => {
  const long = (value: bigint) => new Writer().signed(value).frame;
  for (const [tag, ...rest] of [
    // The last day of 32 bits, and the first a PlainDate does not reach.
    [20, 255, 255, 255, 127],
    [20, ...new Writer().unsigned(100_000_001).frame],
    [23, ...long(8_640_000_000_001n), 0, 0, 0, 0],
    [24, ...long(8_640_000_086_400n), 0, 0, 0, 0],
    // A zone a second ahead of UTC, and a month less a nanosecond.
    [37, ...long(0n), 1, 0, 0, 0],
    [27, 1, 0, 0, 0, ...long(-1n)],
  ]) {
    assert.throws(() => readValue(new Reader(bytes(tag as number, ...rest))), DecodeError, `${tag}`);
  }
});

test("a ZonedTime is written as it is read, or is none", () => {
  for (const text of ["01:02:03Z", "01:02:03.5+23:59", "00:00:00-00:30"]) {
    assert.equal(JSON.stringify(ZonedTime.from(text)), JSON.stringify(text));
  }
  for (const text of ["", "Z", "01:02:03", "01:02:03+9", "01:02:03+24:00", "25:00:00Z", "01:02:03+01:60"]) {
    assert.throws(() => ZonedTime.from(text), RangeError, text);
  }
});

test("a datetime is laid in 8 bytes, or in 12 where they do not reach it", () => {
  for (const [nanos, size] of [
    [0n, 8],
    [-1n, 8],
    [2n ** 63n - 1n, 8],
    [2n ** 63n, 12],
    [-(2n ** 63n), 8],
    [-(2n ** 63n) - 1n, 12],
  ] as const) {
    const instant = Temporal.Instant.fromEpochNanoseconds(nanos);
    const zoned = instant.toZonedDateTimeISO("-01:00");
    const local = instant.toZonedDateTimeISO("UTC").toPlainDateTime();
    for (const [value, near, far, zone] of [
      [instant, 35, 23, 0],
      [local, 36, 24, 0],
      [zoned, 37, 25, 4],
    ] as const) {
      const lies = laid(value);
      assert.deepEqual([lies[0], lies.length], [size === 8 ? near : far, 1 + size + zone]);
      assert.deepEqual(told(readValue(new Reader(lies))), told(value));
    }
  }
});

test("a column is read as the one type it is said to be of", () => {
  const moment = "2026-12-25T09:30:00.123456789";
  const values = {
    plainDate: Temporal.PlainDate.from(moment),
    plainTime: Temporal.PlainTime.from(moment),
    plainDateTime: Temporal.PlainDateTime.from(moment),
    instant: Temporal.Instant.from(`${moment}Z`),
    zonedDateTime: Temporal.ZonedDateTime.from(`${moment}+09:00[+09:00]`),
    duration: Temporal.Duration.from("P1M"),
    zonedTime: ZonedTime.from("09:30:00Z"),
  };
  const kinds = Object.keys(values) as Array<keyof typeof values>;
  for (const kind of kinds) {
    assert.equal(t[kind].read(values[kind]), values[kind]);
    for (const other of [...kinds.filter((one) => one !== kind).map((one) => values[one]), 5, null]) {
      assert.throws(() => t[kind].read(other), DecodeError);
    }
  }
  assert.deepEqual(t.date.read(values.instant), new Date("2026-12-25T09:30:00.123Z"));
  assert.deepEqual(t.date.read(values.zonedDateTime), new Date("2026-12-25T00:30:00.123Z"));
  assert.throws(() => t.date.read(values.plainDate), DecodeError);
  assert.throws(() => t.record({}).read(values.instant), DecodeError);
});

test("a row is read as the shape it is given, or fails naming the column", () => {
  const frame = new Writer().unsigned(1).text("name").byte(0).unsigned(1);
  const result = readResult(new Reader(frame.byte(18).text("Alice").frame));
  assert.deepEqual(result.as({ name: t.text }), [{ name: "Alice" }]);
  const wrong = (error: unknown) => error instanceof DecodeError && error.message.startsWith("name: ");
  assert.throws(() => result.as({ name: t.number }), wrong);
});
