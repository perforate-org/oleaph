// The data that node/intl-of.mjs formats in a language with, read off the
// `Intl` of the Node that builds the app: what each choice of options makes
// of a sample, with fields in place of the sample's parts. So an app
// grows by some 100 kB a language, not a table of all that CLDR says of it.
//
// A pattern is a text whose fields stand in braces: `{n}` is a number's
// digits, `{M2}` a month in two digits, `{M#3}` a month by its name in the
// list of names 3.

import { createRequire } from "node:module";
import { runInNewContext } from "node:vm";
import { readFileSync } from "node:fs";

const sdk = createRequire(import.meta.url);

/** The options of a date's and of a time's fields, by the letter that stands for each. */
const WEEKDAY = { r: "narrow", s: "short", l: "long" };
const YEAR = { n: "numeric", 2: "2-digit" };
const MONTH = { ...YEAR, ...WEEKDAY };
const ZONE = { s: "short", l: "long" };
/** A day's hours as the language has them, in twelves, and up to 24: their spaces may differ. */
const CYCLES = [{}, { hour12: true }, { hour12: false }];
const STYLES = ["full", "long", "medium", "short"];

/** `of` with each letter, and `-` for none. */
const each = (of) => ["-", ...Object.keys(of)];

/** The moment whose parts are samples: a Tuesday, each field but the year of one digit. */
const SAMPLE = Date.UTC(2003, 2, 4, 5, 6, 7);
const HOUR = 3_600_000;

/** The moments that say each name a field has, first to last. */
const NAMED = {
  month: Array.from({ length: 12 }, (_, month) => Date.UTC(2003, month, 4, 5, 6, 7)),
  weekday: Array.from({ length: 7 }, (_, day) => Date.UTC(2003, 2, 2 + day, 5, 6, 7)),
  dayPeriod: Array.from({ length: 24 }, (_, hour) => Date.UTC(2003, 2, 4) + hour * HOUR),
  timeZoneName: [SAMPLE],
};
const FIELDS = {
  year: ["y", 2003],
  month: ["M", 3],
  day: ["d", 4],
  hour: ["h", 5],
  minute: ["m", 6],
  second: ["s", 7],
  weekday: ["w"],
  dayPeriod: ["p"],
  timeZoneName: ["z"],
};

/** Each value once, by its place in `held`. */
class Once {
  held = [];
  #places = new Map();

  place(value) {
    const key = JSON.stringify(value);
    let place = this.#places.get(key);
    if (place === undefined) {
      place = this.held.push(value) - 1;
      this.#places.set(key, place);
    }
    return place;
  }
}

/** What stops a language whose dates or numbers node/intl-of.mjs cannot say. */
function unsaid(tag, what) {
  return new Error(`an app cannot format in the language ${JSON.stringify(tag)}: ${what}`);
}

/** The ten digits `tag` writes numbers in. */
function digitsOf(tag) {
  const format = new Intl.NumberFormat(tag, { useGrouping: false });
  return Array.from({ length: 10 }, (_, digit) => format.format(digit)).join("");
}

function numbers(tag) {
  const of = (options, value) => new Intl.NumberFormat(tag, options).formatToParts(value);
  const pick = (parts, type) => parts.find((part) => part.type === type)?.value;
  const DIGITS = new Set(["integer", "group", "decimal", "fraction", "infinity"]);
  const NAMES = { currency: "{c}", percentSign: "{p}", minusSign: "{-}", plusSign: "{+}", compact: "{k}" };
  const pattern = (parts) => {
    let text = "";
    for (const { type, value } of parts) {
      if (DIGITS.has(type)) text += text.endsWith("{n}") ? "" : "{n}";
      else text += NAMES[type] ?? value;
    }
    return text;
  };
  // Of a number above zero, below it, and above it with its sign.
  const signed = (options, value = 1) => [
    pattern(of(options, value)),
    pattern(of(options, -value)),
    pattern(of({ ...options, signDisplay: "always" }, value)),
  ];
  const grouped = (options) => of({ ...options, useGrouping: "always" }, 123456789012);
  // The digits of the last group and of those before.
  const runs = (options) =>
    grouped(options)
      .filter(({ type }) => type === "integer")
      .map(({ value }) => value.length)
      .slice(-2)
      .reverse();

  const templates = new Once();
  // By sign, the standard ones first; then again as infinity has them, which
  // stands closer to a currency's code.
  const template = (options) =>
    templates.place(
      [1, Number.POSITIVE_INFINITY].flatMap((value) =>
        ["standard", "accounting"].flatMap((currencySign) =>
          signed({ style: "currency", currencySign, ...options }, value),
        ),
      ),
    );
  const code = template({ currency: "USD", currencyDisplay: "code" });
  const symbols = (currencyDisplay) => {
    const found = {};
    for (const currency of Intl.supportedValuesOf("currency")) {
      const options = { currency, currencyDisplay };
      const symbol = pick(of({ style: "currency", ...options }, 1), "currency");
      const place = template(options);
      if (symbol !== currency || place !== code) found[currency] = [symbol, place];
    }
    return found;
  };
  const symbol = symbols("symbol");
  const narrow = Object.fromEntries(
    Object.entries(symbols("narrowSymbol")).filter(([name, said]) => `${said}` !== `${symbol[name]}`),
  );

  // The digits after the point of those that have not two.
  const places = {};
  for (const currency of Intl.supportedValuesOf("currency")) {
    const format = new Intl.NumberFormat(tag, { style: "currency", currency });
    const { maximumFractionDigits } = format.resolvedOptions();
    if (maximumFractionDigits !== 2) places[currency] = maximumFractionDigits;
  }

  const plural = new Intl.PluralRules(tag);
  // From a thousand up, how many digits each power of ten drops, and what
  // stands for them, by the plural of what is left.
  const compact = (compactDisplay) =>
    Array.from({ length: 18 }, (_, at) => {
      const options = { notation: "compact", compactDisplay, useGrouping: false, maximumFractionDigits: 1 };
      const power = at + 3;
      const format = new Intl.NumberFormat(tag, options);
      const whole = pick(format.formatToParts(2 * 10 ** power), "integer").length;
      const drops = power + 1 - whole;
      const said = {};
      // The plurals turn on the last two digits, and on whether there is a part.
      const least = 10 ** (whole - 1);
      const lefts = Array.from({ length: Math.min(30, 9 * least) }, (_, more) => least + more);
      for (const left of [...lefts, least + 0.5]) {
        const parts = format.formatToParts(Math.round(left * 10) * 10 ** (drops - 1));
        const word = pick(parts, "compact");
        if (word === undefined) return [0];
        // French says a thousand as a word alone, "mille".
        const alone = pick(parts, "integer") === undefined;
        said[alone ? "alone" : plural.select(left)] ??= [pattern(parts), word];
      }
      const all = Object.values(said);
      return [drops, all.every((one) => `${one}` === `${all[0]}`) ? { other: all[0] } : said];
    });

  return {
    digits: digitsOf(tag),
    system: new Intl.NumberFormat(tag).resolvedOptions().numberingSystem,
    decimal: pick(of({}, 1.5), "decimal"),
    group: pick(grouped({}), "group"),
    minus: pick(of({}, -1), "minusSign"),
    plus: pick(of({ signDisplay: "always" }, 1), "plusSign"),
    percent: pick(of({ style: "percent" }, 1), "percentSign"),
    nan: pick(of({}, Number.NaN), "nan"),
    infinity: pick(of({}, Number.POSITIVE_INFINITY), "infinity"),
    groups: {
      standard: runs({}),
      accounting: runs({ style: "currency", currency: "USD", currencySign: "accounting" }),
      // How many digits must stand before the last group for there to be one.
      least: of({}, 1234).some(({ type }) => type === "group") ? 1 : 2,
    },
    plain: signed({}),
    hundred: signed({ style: "percent" }),
    templates: templates.held,
    places,
    code,
    symbol,
    narrow,
    short: compact("short"),
    long: compact("long"),
  };
}

function dates(tag, digits) {
  const names = new Once();
  const make = (options) => new Intl.DateTimeFormat(tag, { timeZone: "UTC", ...options });
  const { calendar } = make({}).resolvedOptions();
  if (calendar !== "gregory") throw unsaid(tag, `it dates by the calendar ${calendar}`);
  const latin = (text) => [...text].map((digit) => (digits.includes(digit) ? digits.indexOf(digit) : digit)).join("");
  const pattern = (options) => {
    const format = make(options);
    let text = "";
    for (const { type, value } of format.formatToParts(SAMPLE)) {
      const [letter, number] = FIELDS[type] ?? [];
      if (type === "literal") text += value;
      else if (letter === undefined) throw unsaid(tag, `its dates have a part ${type}`);
      else if (number !== undefined && latin(value) === `${number}`) text += `{${letter}}`;
      else if (number !== undefined && latin(value) === `0${number % 100}`) text += `{${letter}2}`;
      else {
        const said = NAMED[type]?.map((at) => format.formatToParts(at).find((part) => part.type === type)?.value);
        if (said === undefined) throw unsaid(tag, `it writes a ${type} as ${value}`);
        text += `{${letter}#${names.place(said)}}`;
      }
    }
    return text;
  };
  const chosen = (fields) => Object.fromEntries(fields.filter(([, option]) => option !== undefined));
  /** `both` with `slot` in the place of `part`. */
  const around = (both, part, slot) => {
    if (both.split(part).length !== 2) throw unsaid(tag, `it writes ${part} within ${both}`);
    return both.replace(part, () => slot);
  };

  const patterns = new Once();
  const days = {};
  const clock = { hour: "2-digit", minute: "2-digit", hour12: false };
  const clocked = pattern(clock);
  for (const w of each(WEEKDAY)) {
    for (const y of each(YEAR)) {
      for (const M of each(MONTH)) {
        for (const d of each(YEAR)) {
          const options = chosen([["weekday", WEEKDAY[w]], ["year", YEAR[y]], ["month", MONTH[M]], ["day", YEAR[d]]]);
          if (Object.keys(options).length === 0) continue;
          const timed = around(pattern({ ...options, ...clock }), clocked, "{T}");
          days[w + y + M + d] = [patterns.place(pattern(options)), patterns.place(timed)];
        }
      }
    }
  }
  const times = {};
  for (const h of each(YEAR)) {
    for (const m of each(YEAR)) {
      for (const s of each(YEAR)) {
        for (const z of each(ZONE)) {
          const options = chosen([["hour", YEAR[h]], ["minute", YEAR[m]], ["second", YEAR[s]], ["timeZoneName", ZONE[z]]]);
          if (Object.keys(options).length === 0) continue;
          // A zone alone brings a date, which it follows.
          if (h + m + s === "---") {
            const zoned = around(pattern({ day: "numeric", ...options }), pattern({ day: "numeric" }), "{D}");
            times[h + m + s + z] = [patterns.place(zoned)];
            continue;
          }
          times[h + m + s + z] = CYCLES.map((cycle) => patterns.place(pattern({ ...options, ...cycle })));
        }
      }
    }
  }
  // By a date's style, `-` for none, and a time's.
  const styles = {};
  for (const date of ["-", ...STYLES]) {
    for (const time of ["-", ...STYLES]) {
      const options = chosen([["dateStyle", date], ["timeStyle", time]].map(([name, style]) => [name, style === "-" ? undefined : style]));
      if (date === "-" && time === "-") continue;
      styles[`${date} ${time}`] = (time === "-" ? [{}] : CYCLES).map((cycle) => patterns.place(pattern({ ...options, ...cycle })));
    }
  }
  const cycle = (options) => make({ hour: "numeric", ...options }).resolvedOptions().hourCycle;
  return {
    cycles: [cycle({}), cycle({ hour12: true }), cycle({ hour12: false })],
    names: names.held,
    patterns: patterns.held,
    days,
    times,
    styles,
  };
}

/** The rules of `tag`'s plurals: FormatJS's, as code. */
function plurals(tag) {
  for (let at = tag; at !== ""; at = at.slice(0, Math.max(0, at.lastIndexOf("-")))) {
    let path;
    try {
      path = sdk.resolve(`@formatjs/intl-pluralrules/locale-data/${at}.js`);
    } catch {
      continue;
    }
    const kept = { Intl: {} };
    kept.globalThis = kept;
    runInNewContext(readFileSync(path, "utf8"), kept);
    const [{ data }] = kept.__FORMATJS_PLURALRULES_DATA__;
    return `{ categories: ${JSON.stringify(data.categories)}, rule: ${data.fn} }`;
  }
  throw unsaid(tag, "its plurals are not known");
}

/** A module whose default export holds each language of `tags`, the first of which stands for others. */
export function localesModule(tags) {
  const held = tags.map((tag) => {
    let name;
    try {
      [name] = Intl.getCanonicalLocales(tag);
    } catch (cause) {
      throw new Error(`${JSON.stringify(tag)} names no language`, { cause });
    }
    if (Intl.NumberFormat.supportedLocalesOf(name).length === 0) throw unsaid(name, "Node knows nothing of it");
    if (/-u-/.test(name)) throw unsaid(name, "it asks for more than a language");
    const number = numbers(name);
    const date = dates(name, number.digits);
    return `{ tag: ${JSON.stringify(name)}, number: ${JSON.stringify(number)}, date: ${JSON.stringify(date)}, plural: ${plurals(name)} }`;
  });
  return `export default [${held.join(",\n")}];`;
}
