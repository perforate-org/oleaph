// An `Intl` of the languages it is given, as bin/intl-data.js reads them off
// Node's: `NumberFormat` (decimals, percents, currencies, and compact),
// `DateTimeFormat` (styles and fields, in UTC or at an offset) and
// `PluralRules`. What it cannot say as Node would, it refuses with a
// `RangeError`: it never gives another text in its stead.

/** Refuses what an app's `Intl` has not. */
function lacks(what) {
  throw new RangeError(`the Intl of an Oleaph app has not ${what}`);
}

/** The option `name` of `options`: one of `among`, or `otherwise`. */
function choice(options, name, among, otherwise) {
  const given = options[name];
  if (given === undefined) return otherwise;
  const said = String(given);
  if (!among.includes(said)) throw new RangeError(`Value ${said} out of range for Intl options property ${name}`);
  return said;
}

/** Refuses each option of `refused` that is given, but for the value it allows. */
function refuse(options, refused) {
  for (const [name, allowed] of Object.entries(refused)) {
    if (options[name] !== undefined && options[name] !== allowed) lacks(`the option ${name}: ${options[name]}`);
  }
}

/** The integer option `name` of `options`, from `least` to `most`. */
function count(options, name, least, most) {
  if (options[name] === undefined) return undefined;
  const given = Number(options[name]);
  if (!(given >= least && given <= most)) throw new RangeError(`${name} value is out of range.`);
  return Math.floor(given);
}

/** The languages `asked` names, in order. */
function requested(asked) {
  if (asked === undefined) return [];
  if (asked === null) throw new TypeError("Incorrect locale information provided");
  return (typeof asked === "string" || !(Symbol.iterator in Object(asked)) ? [asked] : [...asked]).map((tag) => {
    const said = String(tag);
    if (!/^[a-z]{2,8}(?:-[a-z0-9]{1,8})*$/i.test(said)) {
      throw new RangeError(`Incorrect locale information provided: ${said}`);
    }
    if (/-u-/i.test(said)) lacks(`the language ${said}: give what follows -u- as options`);
    return said;
  });
}

/** A pattern as its parts: texts, and fields as `{ field }`. */
const taken = new Map();
function partsOf(pattern) {
  let parts = taken.get(pattern);
  if (parts === undefined) {
    parts = pattern
      .split(/\{([^}]+)\}/)
      .map((said, at) => (at % 2 === 1 ? { field: said } : { text: said }))
      .filter(({ text }) => text !== "");
    taken.set(pattern, parts);
  }
  return parts;
}

/** Joins the texts of `parts`. */
const joined = (parts) => parts.map(({ value }) => value).join("");

/** Adds the literal `value`, as one with the literal before it. */
function literal(parts, value) {
  const last = parts.at(-1);
  if (last?.type === "literal") last.value += value;
  else parts.push({ type: "literal", value });
}

/**
 * A decimal: whether it is below zero, its digits, and how many of them
 * stand before the point (none or fewer for a small one). Read off the
 * shortest text of a number, as its user wrote it.
 */
function decimalOf(value) {
  const said = typeof value === "bigint" ? `${value}` : typeof value === "string" ? value.trim() : undefined;
  const text = said !== undefined && /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(said) ? said : Number(value);
  if (Number.isNaN(text)) return { special: "nan", below: false };
  if (text === Infinity || text === -Infinity) return { special: "infinity", below: text < 0 };
  const [, sign, whole, part = "", power = "0"] = /^([+-]?)(\d*)\.?(\d*)(?:e([+-]?\d+))?$/i.exec(`${text}`);
  const all = whole + part;
  const zeros = /^0*/.exec(all)[0].length;
  const digits = all.slice(zeros).replace(/0+$/, "");
  return {
    below: sign === "-" || Object.is(text, -0),
    digits,
    point: digits === "" ? 0 : whole.length + Number(power) - zeros,
  };
}

/** `decimal` rounded to its first `kept` digits, a half away from zero. */
function rounded(decimal, kept) {
  const { below, digits, point } = decimal;
  if (kept >= digits.length) return decimal;
  if (kept < 0 || (kept === 0 && digits[0] < "5")) return { below, digits: "", point: 0 };
  if (digits[kept] < "5") return { below, digits: digits.slice(0, kept).replace(/0+$/, ""), point };
  const nines = /9*$/.exec(digits.slice(0, kept))[0].length;
  const left = digits.slice(0, kept - nines);
  if (left === "") return { below, digits: "1", point: point + 1 };
  return { below, digits: left.slice(0, -1) + (Number(left.at(-1)) + 1), point };
}

/** How digits are cut and filled, from the options of a number's format. */
function precisionOf(options, least, most) {
  const integers = count(options, "minimumIntegerDigits", 1, 21) ?? 1;
  const fewest = count(options, "minimumSignificantDigits", 1, 21);
  const greatest = count(options, "maximumSignificantDigits", fewest ?? 1, 21);
  if (fewest !== undefined || greatest !== undefined) {
    return { integers, significant: [fewest ?? 1, greatest ?? 21] };
  }
  let fill = count(options, "minimumFractionDigits", 0, 100);
  let cut = count(options, "maximumFractionDigits", 0, 100);
  if (fill === undefined && cut === undefined) return { integers, fraction: [least, most], given: false };
  fill ??= Math.min(least, cut);
  cut ??= Math.max(most, fill);
  if (fill > cut) throw new RangeError("maximumFractionDigits value is out of range.");
  return { integers, fraction: [fill, cut], given: true };
}

/** `decimal` as `precision` cuts it. */
function cut(decimal, { significant, fraction }) {
  return rounded(decimal, significant === undefined ? decimal.point + fraction[1] : significant[1]);
}

/** The digits of a cut `decimal` before the point and after it, filled as `precision` has it. */
function filled({ digits, point }, { integers, significant, fraction }) {
  const whole = point > 0 ? digits.slice(0, point).padEnd(point, "0") : "";
  const part = point > 0 ? digits.slice(point) : digits && "0".repeat(-point) + digits;
  const least = significant === undefined ? fraction[0] : digits === "" ? significant[0] - 1 : significant[0] - point;
  return [whole.padStart(integers, "0"), part.padEnd(Math.max(0, least), "0")];
}

/** The options of a number that an app's `Intl` has not, with what it does. */
const UNROUNDED = { roundingIncrement: 1, roundingMode: "halfExpand", roundingPriority: "auto" };

function numberFormatOf(find, first) {
  return class NumberFormat {
    #data;
    #said;
    #precision;
    #patterns;
    #special;
    #symbol;
    #format = (value) => joined(this.#parts(value));

    constructor(locales, options = {}) {
      const { tag, number: data, plural } = find(locales) ?? first;
      refuse(options, { ...UNROUNDED, numberingSystem: data.system });
      const style = choice(options, "style", ["decimal", "percent", "currency", "unit"], "decimal");
      const notation = choice(options, "notation", ["standard", "compact", "scientific", "engineering"], "standard");
      if (style === "unit") lacks("units");
      if (notation !== "standard" && notation !== "compact") lacks(`the notation ${notation}`);
      const compact = notation === "compact";
      const display = choice(options, "compactDisplay", ["short", "long"], "short");
      const signDisplay = choice(options, "signDisplay", ["auto", "never", "always", "exceptZero", "negative"], "auto");
      const trailingZeroDisplay = choice(options, "trailingZeroDisplay", ["auto", "stripIfInteger"], "auto");
      const said = { locale: tag, numberingSystem: data.system, style };
      let usual = style === "percent" ? [0, 0] : [0, 3];
      if (style === "currency") {
        if (options.currency === undefined) throw new TypeError("Currency code is required with currency style.");
        const currency = String(options.currency).toUpperCase();
        if (!/^[A-Z]{3}$/.test(currency)) throw new RangeError(`Invalid currency code : ${options.currency}`);
        said.currency = currency;
        said.currencyDisplay = choice(options, "currencyDisplay", ["symbol", "narrowSymbol", "code", "name"], "symbol");
        said.currencySign = choice(options, "currencySign", ["standard", "accounting"], "standard");
        if (said.currencyDisplay === "name") lacks("the names of currencies");
        const places = data.places[currency] ?? 2;
        usual = [places, places];
      }
      const { symbol, narrow, templates, code } = data;
      const shown = { symbol, narrowSymbol: { ...symbol, ...narrow }, code: {} }[said.currencyDisplay ?? "code"];
      const [text, place] = shown[said.currency] ?? [said.currency, code];
      const from = said.currencySign === "accounting" ? 3 : 0;
      const signs = (at) => templates[place].slice(at, at + 3);
      this.#patterns = { decimal: data.plain, percent: data.hundred, currency: signs(from) }[style];
      this.#special = style === "currency" ? signs(from + 6) : this.#patterns;
      this.#symbol = text;
      this.#precision = precisionOf(options, ...(compact ? [0, 0] : usual));
      const { integers, significant, fraction } = this.#precision;
      said.minimumIntegerDigits = integers;
      if (significant === undefined) [said.minimumFractionDigits, said.maximumFractionDigits] = fraction;
      else [said.minimumSignificantDigits, said.maximumSignificantDigits] = significant;
      said.useGrouping = grouping(options.useGrouping, compact);
      said.notation = notation;
      if (compact) said.compactDisplay = display;
      Object.assign(said, { signDisplay, ...UNROUNDED, trailingZeroDisplay });
      this.#said = said;
      this.#data = { ...data, plural };
    }

    get format() {
      return this.#format;
    }

    formatToParts(value) {
      return this.#parts(value);
    }

    resolvedOptions() {
      return { ...this.#said };
    }

    /** `decimal` cut for a compact notation: with the digits it dropped, and what stands for them. */
    #compacted(decimal) {
      const { compactDisplay } = this.#said;
      const drops = (power) => (power < 3 ? [0] : this.#data[compactDisplay][Math.min(power, 20) - 3]);
      // Rounding may reach the next power of ten, and its word.
      let entry = drops(decimal.point - 1);
      for (;;) {
        const left = { ...decimal, point: decimal.digits === "" ? 0 : decimal.point - entry[0] };
        const { given, significant } = this.#precision;
        const usual = !given && significant === undefined;
        const kept = usual ? rounded(left, Math.max(2, left.point)) : cut(left, this.#precision);
        const next = drops(kept.point + entry[0] - 1);
        if (kept.digits === "" || next === entry || next[0] === entry[0]) return [kept, next[1], usual];
        entry = next;
      }
    }

    #parts(value) {
      const { style, notation, signDisplay, trailingZeroDisplay } = this.#said;
      const { digits, minus, plus, percent, decimal: point } = this.#data;
      let decimal = decimalOf(value);
      let word;
      let number;
      if (decimal.special !== undefined) {
        number = [{ type: decimal.special, value: this.#data[decimal.special] }];
      } else {
        if (style === "percent" && decimal.digits !== "") decimal = { ...decimal, point: decimal.point + 2 };
        let words;
        let usual = false;
        if (notation === "compact") [decimal, words, usual] = this.#compacted(decimal);
        else decimal = cut(decimal, this.#precision);
        const precision = usual ? { ...this.#precision, fraction: [0, 0] } : this.#precision;
        let [whole, part] = filled(decimal, precision);
        if (trailingZeroDisplay === "stripIfInteger" && /^0*$/.test(part)) part = "";
        const own = (text) => text.replace(/\d/g, (digit) => digits[digit]);
        number = this.#grouped(whole).map((piece) => ({ ...piece, value: own(piece.value) }));
        if (part !== "") number.push({ type: "decimal", value: point }, { type: "fraction", value: own(part) });
        if (words !== undefined) {
          const plain = part === "" ? whole : `${whole}.${part}`;
          word = (plain === "1" && words.alone) || words[this.#data.plural.rule(plain, false)] || words.other;
        }
      }
      const zero = decimal.digits === "";
      const nan = decimal.special === "nan";
      const signed = {
        auto: decimal.below ? 1 : 0,
        never: 0,
        always: decimal.below ? 1 : 2,
        exceptZero: zero || nan ? 0 : decimal.below ? 1 : 2,
        negative: decimal.below && !zero ? 1 : 0,
      }[signDisplay];
      const parts = [];
      const say = (pattern, inner) => {
        for (const { field, text } of partsOf(pattern)) {
          if (field === undefined) literal(parts, text);
          else if (field === "n") inner();
          else if (field === "c") parts.push({ type: "currency", value: this.#symbol });
          else if (field === "p") parts.push({ type: "percentSign", value: percent });
          else if (field === "-") parts.push({ type: "minusSign", value: minus });
          else if (field === "+") parts.push({ type: "plusSign", value: plus });
          else parts.push({ type: "compact", value: word[1] });
        }
      };
      const bare = () => parts.push(...number);
      const patterns = decimal.special === undefined ? this.#patterns : this.#special;
      say(patterns[signed], word === undefined ? bare : () => say(word[0], bare));
      return parts;
    }

    /** The digits `whole` in groups, as parts. */
    #grouped(whole) {
      const { useGrouping, currencySign = "standard", signDisplay } = this.#said;
      const { groups, group } = this.#data;
      // ICU forgets the accounting way for a number without its sign.
      const [last, before] = groups[signDisplay === "never" ? "standard" : currencySign];
      const lead = { min2: 2, auto: groups.least, always: 1 }[useGrouping];
      if (lead === undefined || whole.length < last + lead) return [{ type: "integer", value: whole }];
      const pieces = [whole.slice(-last)];
      for (let left = whole.slice(0, -last); left !== ""; left = left.slice(0, -before)) pieces.unshift(left.slice(-before));
      return pieces.flatMap((value, at) => [...(at === 0 ? [] : [{ type: "group", value: group }]), { type: "integer", value }]);
    }

    static supportedLocalesOf(locales) {
      return requested(locales).filter((tag) => find(tag) !== undefined);
    }
  };
}

/** What `useGrouping` asks for. */
function grouping(given, compact) {
  if (given === undefined || given === "true" || given === "false") return compact ? "min2" : "auto";
  if (given === true) return "always";
  if (!given) return false;
  return choice({ useGrouping: given }, "useGrouping", ["min2", "auto", "always"]);
}

/** The letters bin/intl-data.js knows the options of a field by. */
const LETTERS = { numeric: "n", "2-digit": "2", narrow: "r", short: "s", long: "l" };
const NUMERIC = ["numeric", "2-digit"];
const NAMED = ["narrow", "short", "long"];
const DATE = [["weekday", NAMED], ["year", NUMERIC], ["month", [...NUMERIC, ...NAMED]], ["day", NUMERIC]];
const TIME = [["hour", NUMERIC], ["minute", NUMERIC], ["second", NUMERIC], ["timeZoneName", ["short", "long"]]];
const STYLES = ["full", "long", "medium", "short"];
const PARTS = { y: "year", M: "month", d: "day", h: "hour", m: "minute", s: "second", w: "weekday", p: "dayPeriod", z: "timeZoneName" };

/** The name and the offset, in minutes, of the zone `given`. */
function zoneOf(given) {
  if (given === undefined || /^(?:utc|gmt|etc\/utc|etc\/gmt)$/i.test(given)) return ["UTC", 0];
  const [, sign, hours, minutes = "00"] = /^([+-])([01]\d|2[0-3])(?::?([0-5]\d))?$/.exec(given) ?? [];
  if (sign === undefined) lacks(`the time zone ${given}: give its offset, as +09:00`);
  const offset = Number(hours) * 60 + Number(minutes);
  return [`${offset === 0 ? "+" : sign}${hours}:${minutes}`, sign === "-" ? -offset : offset];
}

function dateTimeFormatOf(find, first) {
  return class DateTimeFormat {
    #data;
    #digits;
    #said;
    #offset;
    #pattern;
    // V8 gives plain spaces for narrow ones here, though not in the parts.
    #format = (date) => joined(this.formatToParts(date)).replaceAll("\u202f", " ");

    /**
     * `required` is the kind of field `options` must ask for, or the format
     * shows those of the kinds `defaults`, as ECMA-402 names them.
     */
    constructor(locales, options = {}, [required, defaults] = ["any", ["date"]]) {
      const { tag, number, date: data } = find(locales) ?? first;
      const { system, digits } = number;
      refuse(options, {
        calendar: "gregory",
        numberingSystem: system,
        era: undefined,
        dayPeriod: undefined,
        fractionalSecondDigits: undefined,
      });
      const [timeZone, offset] = zoneOf(options.timeZone);
      const said = { locale: tag, calendar: "gregory", numberingSystem: system, timeZone };
      const chosen = {};
      for (const [name, among] of [...DATE, ...TIME]) {
        const option = choice(options, name, among);
        if (option !== undefined) chosen[name] = option;
      }
      const dateStyle = choice(options, "dateStyle", STYLES);
      const timeStyle = choice(options, "timeStyle", STYLES);
      const styled = dateStyle !== undefined || timeStyle !== undefined;
      if (styled) {
        const [other] = Object.keys(chosen);
        if (other !== undefined) throw new TypeError(`Can't set option ${other} when ${dateStyle ? "dateStyle" : "timeStyle"} is used`);
        const stray = { date: timeStyle && "timeStyle", time: dateStyle && "dateStyle" }[required];
        if (stray !== undefined) throw new TypeError(`Invalid option : ${stray}`);
      } else {
        const has = (fields) => fields.some(([name]) => name !== "timeZoneName" && chosen[name] !== undefined);
        const met = (required !== "time" && has(DATE)) || (required !== "date" && has(TIME));
        const filling = met ? [] : defaults;
        if (filling.includes("date")) Object.assign(chosen, { year: "numeric", month: "numeric", day: "numeric" });
        if (filling.includes("time")) Object.assign(chosen, { hour: "numeric", minute: "numeric", second: "numeric" });
      }
      const cycle = this.#cycle(options, data.cycles);
      const twelve = cycle === "h12" || cycle === "h11";
      // As bin/intl-data.js has them: the language's own, in twelves, up to 24.
      const own = options.hour12 === undefined && options.hourCycle === undefined;
      const cycled = (places) => data.patterns[places[own ? 0 : twelve ? 1 : 2] ?? places[0]];
      if (styled) {
        this.#pattern = cycled(data.styles[`${dateStyle ?? "-"} ${timeStyle ?? "-"}`]);
      } else {
        const key = (fields) => fields.map(([name]) => LETTERS[chosen[name]] ?? "-").join("");
        const [date, time] = [key(DATE), key(TIME)];
        const [alone, timed] = (data.days[date] ?? []).map((place) => data.patterns[place]);
        const clock = time === "----" ? undefined : cycled(data.times[time]);
        if (clock === undefined) this.#pattern = alone;
        else if (time.startsWith("---")) this.#pattern = clock.replace("{D}", () => alone);
        else this.#pattern = alone === undefined ? clock : timed.replace("{T}", () => clock);
      }
      if (timeZone !== "UTC" && this.#pattern.includes("{z")) lacks(`a name for the time zone ${timeZone}`);
      if (/\{h/.test(this.#pattern)) Object.assign(said, { hourCycle: cycle, hour12: twelve });
      Object.assign(said, chosen, dateStyle && { dateStyle }, timeStyle && { timeStyle });
      this.#said = said;
      this.#data = data;
      this.#digits = digits;
      this.#offset = offset;
    }

    #cycle(options, [usual, twelve, whole]) {
      const asked = choice(options, "hourCycle", ["h11", "h12", "h23", "h24"]);
      if (options.hour12 !== undefined) return options.hour12 ? twelve : whole;
      return asked ?? usual;
    }

    get format() {
      return this.#format;
    }

    formatToParts(date) {
      const moment = date === undefined ? Date.now() : Number(date);
      if (!(Math.abs(moment) <= 8.64e15)) throw new RangeError("Invalid time value");
      const at = new Date(Math.trunc(moment) + this.#offset * 60_000);
      const hour = at.getUTCHours();
      const year = at.getUTCFullYear();
      const values = {
        // There is no year 0: the one before 1 is 1 BC.
        y: year > 0 ? year : 1 - year,
        M: at.getUTCMonth() + 1,
        d: at.getUTCDate(),
        h: { h12: hour % 12 || 12, h11: hour % 12, h23: hour, h24: hour || 24 }[this.#said.hourCycle],
        m: at.getUTCMinutes(),
        s: at.getUTCSeconds(),
      };
      const named = { M: at.getUTCMonth(), w: at.getUTCDay(), p: hour, z: 0 };
      const parts = [];
      for (const { field, text } of partsOf(this.#pattern)) {
        if (field === undefined) {
          literal(parts, text);
          continue;
        }
        const letter = field[0];
        let value;
        if (field[1] === "#") value = this.#data.names[field.slice(2)][named[letter]];
        else {
          const digits = field[1] === "2" ? `${values[letter] % 100}`.padStart(2, "0") : `${values[letter]}`;
          value = digits.replace(/\d/g, (digit) => this.#digits[digit]);
        }
        parts.push({ type: PARTS[letter], value });
      }
      return parts;
    }

    resolvedOptions() {
      return { ...this.#said };
    }

    static supportedLocalesOf(locales) {
      return requested(locales).filter((tag) => find(tag) !== undefined);
    }
  };
}

function pluralRulesOf(find, first) {
  return class PluralRules {
    #data;
    #said;
    #precision;

    constructor(locales, options = {}) {
      const { tag, plural } = find(locales) ?? first;
      refuse(options, { ...UNROUNDED, notation: "standard", trailingZeroDisplay: "auto" });
      const type = choice(options, "type", ["cardinal", "ordinal"], "cardinal");
      this.#precision = precisionOf(options, 0, 3);
      this.#data = plural;
      this.#said = { locale: tag, type, pluralCategories: [...plural.categories[type]] };
    }

    select(value) {
      const decimal = decimalOf(value);
      if (decimal.special !== undefined) return "other";
      const [whole, part] = filled(cut(decimal, this.#precision), this.#precision);
      return this.#data.rule(part === "" ? whole : `${whole}.${part}`, this.#said.type === "ordinal");
    }

    resolvedOptions() {
      return { ...this.#said, pluralCategories: [...this.#said.pluralCategories] };
    }

    static supportedLocalesOf(locales) {
      return requested(locales).filter((tag) => find(tag) !== undefined);
    }
  };
}

/** The `Intl` of `languages`, the first of which stands for one it has not. */
export function intlOf(languages) {
  const held = new Map(languages.map((language) => [language.tag.toLowerCase(), language]));
  /** The language of the first of `asked` that is held, or whose wider one is. */
  const find = (asked) => {
    for (const tag of requested(asked)) {
      for (let at = tag.toLowerCase(); at !== ""; at = at.slice(0, Math.max(0, at.lastIndexOf("-")))) {
        const language = held.get(at);
        if (language !== undefined) return language;
      }
    }
    return undefined;
  };
  const [first] = languages;
  const classes = {
    NumberFormat: numberFormatOf(find, first),
    DateTimeFormat: dateTimeFormatOf(find, first),
    PluralRules: pluralRulesOf(find, first),
  };
  const callable = (Format) =>
    // Node lets both be called without `new`.
    new Proxy(Format, { apply: (target, _, args) => new target(...args) });
  const Intl = {
    DateTimeFormat: callable(classes.DateTimeFormat),
    NumberFormat: callable(classes.NumberFormat),
    PluralRules: classes.PluralRules,
    getCanonicalLocales: (locales) => [...new Set(requested(locales))],
  };
  for (const [name, Format] of Object.entries(classes)) {
    Object.defineProperty(Format.prototype, Symbol.toStringTag, { value: `Intl.${name}`, configurable: true });
  }
  Object.defineProperty(Intl, Symbol.toStringTag, { value: "Intl", configurable: true });

  /** How numbers, integers and dates say themselves in a language. */
  const dated = (needs) =>
    function toLocaleString(locales, options) {
      const moment = Date.prototype.getTime.call(this);
      return Number.isNaN(moment) ? "Invalid Date" : new classes.DateTimeFormat(locales, options, needs).format(moment);
    };
  const numbered = {
    toLocaleString(locales, options) {
      return new classes.NumberFormat(locales, options).format(this.valueOf());
    },
  };
  const methods = [
    [Number.prototype, numbered],
    [BigInt.prototype, numbered],
    [
      Date.prototype,
      {
        toLocaleString: dated(["any", ["date", "time"]]),
        toLocaleDateString: dated(["date", ["date"]]),
        toLocaleTimeString: dated(["time", ["time"]]),
      },
    ],
  ];
  return { Intl, methods };
}
