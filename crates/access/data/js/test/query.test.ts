// The values and the results of queries as bytes, and as they are written.

import assert from "node:assert/strict";
import { test } from "node:test";

import {
  Decimal,
  DecodeError,
  Float,
  NodeId,
  type QueryParameter,
  t,
  Temporal,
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
