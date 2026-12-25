// The `Intl` an app sees, against Node's own: the same text and the same
// parts, whatever language, value and options.

import assert from "node:assert/strict";
import { test } from "node:test";

type Language = { tag: string };
type Method = (...args: unknown[]) => string;

// @ts-expect-error JavaScript, without types.
const { localesModule }: { localesModule(tags: string[]): string } = await import("../bin/intl-data.js");
// @ts-expect-error JavaScript, without types.
const { intlOf }: { intlOf(languages: Language[]): { Intl: typeof Intl; methods: [object, Record<string, Method>][] } } = await import("../node/intl-of.mjs");

const LANGUAGES = ["en", "ja", "de", "fr", "es", "it", "pl", "ru", "en-GB", "en-IN", "hi", "ko", "pt-BR", "sv", "vi", "zh-CN", "zh-TW", "ar-EG"];

const source = localesModule(LANGUAGES);
const { default: languages } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
const { Intl: Own, methods } = intlOf(languages);

/** Every choice of one value for each name of `among`, `undefined` for none. */
function choices(among: Record<string, unknown[]>): Record<string, unknown>[] {
  return Object.entries(among).reduce<Record<string, unknown>[]>(
    (made, [name, values]) =>
      made.flatMap((options) => values.map((value) => (value === undefined ? options : { ...options, [name]: value }))),
    [{}],
  );
}

type Format = { format(value: unknown): string; formatToParts(value: unknown): object[] };

/** Fails naming what differs, of the first of `values` that does. */
function agree(own: Format, node: Format, values: unknown[], asked: unknown): void {
  for (const value of values) {
    if (own.format(value) !== node.format(value)) {
      assert.equal(own.format(value), node.format(value), `${JSON.stringify(asked)} of ${String(value)}`);
    }
  }
  assert.deepEqual(own.formatToParts(values[0]), node.formatToParts(values[0]), JSON.stringify(asked));
}

const NUMBERS = [
  -1234567.891, 0, -0, 1, -1, 0.5, 1.005, 0.000012345, 12, 99.995, 999.9, 1000, 1234, 1500, 9999, 12345, 99950, 999999,
  1e6, 1.5e6, 2e6, 123456789, 1e9, 5e12, 1e21, 1.2345e25, Number.NaN, Infinity, -Infinity, 12345678901234567890n, "1234.50",
];

test("numbers format as Node formats them", () => {
  const styles = [
    {},
    { style: "percent" },
    ...["USD", "JPY", "EUR", "CHF", "KWD", "XYZ", "INR"].map((currency) => ({ style: "currency", currency })),
  ];
  const digits = [
    {},
    { minimumFractionDigits: 1 },
    { maximumFractionDigits: 1 },
    { minimumFractionDigits: 1, maximumFractionDigits: 4 },
    { minimumSignificantDigits: 3 },
    { maximumSignificantDigits: 2 },
    { minimumIntegerDigits: 3 },
    { trailingZeroDisplay: "stripIfInteger" },
  ];
  for (const tag of LANGUAGES) {
    for (const style of styles) {
      for (const cut of digits) {
        const asked: Record<string, unknown> = { ...style, ...cut };
        agree(new Own.NumberFormat(tag, asked), new Intl.NumberFormat(tag, asked) as Format, NUMBERS, [tag, asked]);
      }
    }
    for (const asked of choices({
      style: [undefined, "percent", "currency"],
      currency: ["EUR"],
      currencyDisplay: [undefined, "code", "narrowSymbol"],
      currencySign: [undefined, "accounting"],
      signDisplay: ["never", "always", "exceptZero", "negative"],
      useGrouping: [undefined, false, true, "min2", "always"],
    })) {
      agree(new Own.NumberFormat(tag, asked), new Intl.NumberFormat(tag, asked) as Format, NUMBERS, [tag, asked]);
    }
  }
});

test("compact numbers format as Node formats them", () => {
  for (const tag of LANGUAGES) {
    for (const asked of choices({
      notation: ["compact"],
      compactDisplay: ["short", "long"],
      maximumFractionDigits: [undefined, 1],
      maximumSignificantDigits: [undefined, 3],
      signDisplay: [undefined, "always"],
    })) {
      agree(new Own.NumberFormat(tag, asked), new Intl.NumberFormat(tag, asked) as Format, NUMBERS, [tag, asked]);
    }
  }
});

const MOMENTS = [Date.UTC(2026, 11, 25, 18, 3, 9), 0, Date.UTC(1999, 0, 2, 12), Date.UTC(2024, 1, 29, 0, 59, 59), new Date(-1)];

test("dates format as Node formats them", () => {
  const numeric = [undefined, "numeric", "2-digit"];
  const named = ["short", "long"];
  const fields = [
    ...choices({ weekday: [undefined, ...named], year: numeric, month: [...numeric, ...named, "narrow"], day: numeric }),
    ...choices({ hour: numeric, minute: numeric, second: numeric, hour12: [undefined, true, false], timeZoneName: [undefined, "short"] }),
    ...choices({ month: numeric.concat(named), day: ["numeric"], weekday: [undefined, "short"], hour: numeric, minute: ["2-digit"], timeZoneName: [undefined, "long"] }),
    ...choices({ hourCycle: ["h11", "h12", "h23", "h24"], hour: ["numeric"], minute: ["2-digit"] }),
  ];
  const styles = [undefined, "full", "long", "medium", "short"];
  const styled = choices({ dateStyle: styles, timeStyle: styles, hour12: [undefined, true, false] });
  for (const tag of LANGUAGES) {
    for (const asked of [...fields, ...styled]) {
      const options = { timeZone: "UTC", ...asked };
      agree(new Own.DateTimeFormat(tag, options), new Intl.DateTimeFormat(tag, options) as Format, MOMENTS, [tag, asked]);
    }
  }
});

test("dates format at an offset", () => {
  for (const timeZone of ["+09:00", "-0330", "+00:00"]) {
    const options = { dateStyle: "medium", timeStyle: "short", timeZone } as const;
    agree(new Own.DateTimeFormat("ja", options), new Intl.DateTimeFormat("ja", options) as Format, MOMENTS, options);
  }
});

test("plurals are Node's", () => {
  for (const tag of LANGUAGES) {
    for (const options of [{}, { type: "ordinal" }, { minimumFractionDigits: 1 }] as const) {
      const [own, node] = [new Own.PluralRules(tag, options), new Intl.PluralRules(tag, options)];
      for (const value of [0, 1, 2, 3, 4, 5, 11, 12, 13, 21, 22, 23, 100, 101, 1.5, 0.1, 1e6, Number.NaN]) {
        assert.equal(own.select(value), node.select(value), `${tag} ${JSON.stringify(options)} of ${value}`);
      }
    }
  }
});

test("numbers and dates say themselves in a language", () => {
  const cases: [unknown, unknown[]][] = [
    [1234.5, ["de"]],
    [1234.5, ["en", { style: "currency", currency: "USD" }]],
    [12345678901234567890n, ["ja"]],
    [new Date(MOMENTS[0]!), ["ja", { timeZone: "UTC" }]],
    [new Date(MOMENTS[0]!), ["en", { timeZone: "UTC", hour: "numeric" }]],
    [new Date(Number.NaN), ["en"]],
  ];
  for (const [value, args] of cases) {
    const [, own] = methods.find(([prototype]) => Object.getPrototypeOf(Object(value)) === prototype)!;
    for (const [name, method] of Object.entries(own)) {
      const node = (value as Record<string, Method>)[name]!;
      assert.equal(method.apply(value, args), node.apply(value, args), `${name} ${JSON.stringify(args)}`);
    }
  }
});

test("a language is the nearest one held, or the first", () => {
  const tag = (asked?: string | string[]) => new Own.NumberFormat(asked).resolvedOptions().locale;
  assert.deepEqual([tag(), tag("ja-JP"), tag("en-GB-oxendict"), tag("EN-gb"), tag(["tlh", "fr-CA"]), tag("tlh")], ["en", "ja", "en-GB", "en-GB", "fr", "en"]);
  assert.deepEqual(Own.NumberFormat.supportedLocalesOf(["ja-JP", "tlh"]), ["ja-JP"]);
  assert.throws(() => tag("not a tag"), RangeError);
});

test("what an app's Intl has not is refused", () => {
  const refused = [
    () => new Own.NumberFormat("en", { style: "unit", unit: "meter" }),
    () => new Own.NumberFormat("en", { style: "currency", currency: "USD", currencyDisplay: "name" }),
    () => new Own.NumberFormat("en", { notation: "scientific" }),
    () => new Own.NumberFormat("en", { roundingMode: "floor" }),
    () => new Own.NumberFormat("en", { maximumFractionDigits: 101 }),
    () => new Own.DateTimeFormat("en", { timeZone: "Asia/Tokyo" }),
    () => new Own.DateTimeFormat("en", { timeZone: "+09:00", timeZoneName: "short" }),
    () => new Own.DateTimeFormat("en", { era: "short" }),
    () => new Own.DateTimeFormat("ja-JP-u-ca-japanese"),
    () => new Own.DateTimeFormat("en").format(Number.NaN),
  ];
  for (const ask of refused) assert.throws(ask, RangeError, `${ask}`);
  assert.throws(() => new Own.NumberFormat("en", { style: "currency" }), TypeError);
  assert.throws(() => new Own.DateTimeFormat("en", { dateStyle: "short", day: "numeric" }), TypeError);
  assert.throws(() => localesModule(["th"]), /calendar buddhist/);
  assert.throws(() => localesModule(["not a tag"]), /names no language/);
});
