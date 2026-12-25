// What node/normalize-of.mjs normalizes texts by, read off the Node that
// builds the app: how characters decompose and compose, and the order of
// the marks that follow one.
//
// Each table is one text, some 60 kB in all, which the app searches as it
// stands: an entry is `\0`, its key and its value. Hangul's syllables are
// in none, as they are reckoned.

/** The code points of the planes that any of this concerns. */
function* characters() {
  for (let at = 0x80; at < 0x30000; at += 1) {
    if (at < 0xd800 || (at > 0xdfff && !(at >= 0xe000 && at < 0xf900))) yield String.fromCodePoint(at);
  }
}

const isSyllable = (character) => character >= "\uac00" && character <= "\ud7a3" && character.length === 1;

/** The marks by the order they take after a character: those of one order stay as they were written. */
function ordered(marks) {
  // Of two marks, the one that moves before the other.
  const before = (left, right) => (right + left).normalize("NFD") === left + right && left !== right;
  const orders = [];
  for (const mark of marks) {
    let [low, high] = [0, orders.length];
    while (low < high) {
      const middle = (low + high) >> 1;
      if (before(orders[middle][0], mark)) low = middle + 1;
      else high = middle;
    }
    if (orders[low] !== undefined && !before(mark, orders[low][0])) orders[low].push(mark);
    else orders.splice(low, 0, [mark]);
  }
  return orders;
}

/** `characters` as the ranges of a regular expression's class. */
function ranges(characters) {
  const points = [...characters].map((character) => character.codePointAt(0)).sort((left, right) => left - right);
  const runs = [];
  for (const point of points) {
    const last = runs.at(-1);
    if (last !== undefined && last[1] === point - 1) last[1] = point;
    else if (last === undefined || last[1] !== point) runs.push([point, point]);
  }
  const said = (point) => `\\u{${point.toString(16)}}`;
  return runs.map(([first, last]) => (first === last ? said(first) : `${said(first)}-${said(last)}`)).join("");
}

/** A module that exports the tables, and by each form what a text must hold for the form to change it. */
export function normalModule() {
  const canonical = [];
  const compatible = [];
  const pairs = [];
  const marks = [];
  const changed = { NFC: new Set(), NFD: new Set(), NFKC: new Set(), NFKD: new Set() };
  for (const character of characters()) {
    for (const [form, held] of Object.entries(changed)) {
      if (character.normalize(form) !== character) held.add(character);
    }
    if (isSyllable(character)) continue;
    const apart = character.normalize("NFD");
    if (apart !== character) {
      canonical.push(character + apart);
      const points = [...apart];
      const last = points.pop();
      const first = points.join("").normalize("NFC");
      if (first !== "" && (first + last).normalize("NFC") === character) pairs.push([first, last, character]);
    }
    const plain = character.normalize("NFKD");
    if (plain !== apart) compatible.push(character + plain);
    // The marks of the last order and of the first change places with any other.
    else if (
      apart === character &&
      ((`\u0345${character}`).normalize("NFD") === `${character}\u0345` && character !== "\u0345" ||
        (`${character}\u0334`).normalize("NFD") === `\u0334${character}` && character !== "\u0334")
    ) {
      marks.push(character);
    }
  }
  for (const mark of marks) for (const held of Object.values(changed)) held.add(mark);
  const seconds = [...pairs.map(([, second]) => second), ..."\u1161\u1162"];
  for (let at = 0x1161; at < 0x11c3; at += 1) if (at < 0x1176 || at > 0x11a7) seconds.push(String.fromCodePoint(at));
  for (const second of seconds) {
    changed.NFC.add(second);
    changed.NFKC.add(second);
  }
  const table = (entries) => JSON.stringify(entries.map((entry) => `\0${entry}`).join(""));
  const orders = ordered(marks).flatMap((same, order) => same.map((mark) => mark + String.fromCodePoint(order + 1)));
  const classes = Object.entries(changed).map(([form, held]) => `${form}: /[${ranges(held)}]/u`);
  return `export const canonical = ${table(canonical)};
export const compatible = ${table(compatible)};
export const pairs = ${table(pairs.map((pair) => pair.join("")))};
export const orders = ${table(orders)};
export const changed = { ${classes.join(", ")} };`;
}
