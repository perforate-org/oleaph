// `String.prototype.normalize`, by the tables of bin/normal-data.js: a text
// is taken apart, its marks are put in order, and it is put together.

/** What `table` holds for `key`. */
function held(table, key) {
  // The half of a character alone would find those it begins.
  const at = /[\ud800-\udbff]$/.test(key) ? -1 : table.indexOf(`\0${key}`);
  if (at === -1) return undefined;
  const from = at + 1 + key.length;
  const to = table.indexOf("\0", from);
  return table.slice(from, to === -1 ? undefined : to);
}

// Hangul's syllables: a leading consonant, a vowel and perhaps a trailing one.
const SYLLABLES = 0xac00;
const LEADING = 0x1100;
const VOWELS = 0x1161;
const TRAILING = 0x11a7;
const [LEADINGS, VOWEL_COUNT, TRAILINGS] = [19, 21, 28];

/** The parts of the syllable `point`, or `undefined` for another character. */
function syllable(point) {
  const at = point - SYLLABLES;
  if (at < 0 || at >= LEADINGS * VOWEL_COUNT * TRAILINGS) return undefined;
  const block = Math.floor(at / TRAILINGS);
  const trailing = at % TRAILINGS;
  const parts = [LEADING + Math.floor(block / VOWEL_COUNT), VOWELS + (block % VOWEL_COUNT)];
  return String.fromCodePoint(...parts, ...(trailing === 0 ? [] : [TRAILING + trailing]));
}

/** The syllable that `first` makes with `second`. */
function joined(first, second) {
  const [leading, vowel] = [first - LEADING, second - VOWELS];
  if (leading >= 0 && leading < LEADINGS && vowel >= 0 && vowel < VOWEL_COUNT) {
    return String.fromCodePoint(SYLLABLES + (leading * VOWEL_COUNT + vowel) * TRAILINGS);
  }
  const [open, trailing] = [first - SYLLABLES, second - TRAILING];
  const whole = open >= 0 && open < LEADINGS * VOWEL_COUNT * TRAILINGS && open % TRAILINGS === 0;
  return whole && trailing > 0 && trailing < TRAILINGS ? String.fromCodePoint(first + trailing) : undefined;
}

/** `normalize` by `tables`, as a method of a text. */
export function normalizeOf({ canonical, compatible, pairs, orders, changed }) {
  /** `find` of each key once. */
  const once = (find) => {
    const found = new Map();
    return (key) => {
      if (!found.has(key)) found.set(key, find(key));
      return found.get(key);
    };
  };
  /** The characters `character` is taken apart into, each with its order: 0 for one that is no mark. */
  const marked = (text) => [...text].map((character) => [character, held(orders, character)?.codePointAt(0) ?? 0]);
  const apart = (character) => syllable(character.codePointAt(0)) ?? held(canonical, character) ?? character;
  const parts = {
    canonical: once((character) => marked(apart(character))),
    compatible: once((character) => marked(held(compatible, character) ?? apart(character))),
  };
  const pair = once((both) => {
    const [first, second] = both;
    return joined(first.codePointAt(0), second.codePointAt(0)) ?? held(pairs, both);
  });

  /** `text` taken apart, its marks in order. */
  function decomposed(text, kind) {
    const all = [];
    for (const character of text) {
      for (const part of parts[kind](character)) {
        let at = all.length;
        while (part[1] !== 0 && at > 0 && all[at - 1][1] > part[1]) at -= 1;
        all.splice(at, 0, part);
      }
    }
    return all;
  }

  /** The characters `all`, those that make one with the last that is no mark put together. */
  function composed(all) {
    const made = [];
    let base = -1;
    let last = 0;
    for (const [character, order] of all) {
      // One that stands between keeps a mark of its order, or lower, from the base.
      const near = base !== -1 && (last < order || base === made.length - 1);
      const both = near ? pair(made[base] + character) : undefined;
      if (both !== undefined) {
        made[base] = both;
        continue;
      }
      if (order === 0) base = made.length;
      last = order;
      made.push(character);
    }
    return made.join("");
  }

  return function normalize(form = "NFC") {
    if (this === undefined || this === null) {
      throw new TypeError("String.prototype.normalize called on null or undefined");
    }
    const text = String(this);
    const said = String(form);
    if (!Object.hasOwn(changed, said)) {
      throw new RangeError(`The normalization form should be one of ${Object.keys(changed).join(", ")}.`);
    }
    if (!changed[said].test(text)) return text;
    const all = decomposed(text, said.includes("K") ? "compatible" : "canonical");
    return said.endsWith("C") ? composed(all) : all.map(([character]) => character).join("");
  };
}
