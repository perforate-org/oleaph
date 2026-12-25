// The `String.prototype.normalize` an app sees, against Node's own.

import assert from "node:assert/strict";
import { test } from "node:test";

// @ts-expect-error JavaScript, without types.
const { normalModule }: { normalModule(): string } = await import("../bin/normal-data.js");
// @ts-expect-error JavaScript, without types.
const { normalizeOf }: { normalizeOf(tables: object): (this: unknown, form?: string) => string } = await import("../node/normalize-of.mjs");

const normalize = normalizeOf(await import(`data:text/javascript,${encodeURIComponent(normalModule())}`));
const FORMS = ["NFC", "NFD", "NFKC", "NFKD"];

function agree(text: string): void {
  for (const form of FORMS) {
    const [own, node] = [normalize.call(text, form), text.normalize(form)];
    if (own !== node) assert.equal(escape(own), escape(node), `${form} of ${escape(text)}`);
  }
}

test("each character normalizes as Node has it, alone and taken apart", () => {
  for (let point = 0; point < 0x32000; point += 1) {
    const character = String.fromCodePoint(point);
    agree(character);
    const apart = character.normalize("NFD");
    if (apart !== character) agree(apart);
  }
});

test("marks in any order normalize as Node has them", () => {
  // Bases, marks of several orders, jamo and what only the K forms change.
  const drawn = [..."aAeがかハ가각각ᆩ한Åﬁ①ｶﾞ\u0301\u0300\u0323\u0327\u0334\u0345\u3099\u05b4\u0f71\u0f72\u0344\u1e69𑂙\u{110ba}\u{1d165}\ud800"];
  // Park and Miller's generator: the same texts in every run.
  let seed = 1;
  const next = (below: number) => (seed = (seed * 48271) % 2147483647) % below;
  for (let run = 0; run < 20_000; run += 1) {
    agree(Array.from({ length: 1 + next(8) }, () => drawn[next(drawn.length)]).join(""));
  }
});

test("a form is NFC unless said, and one of four", () => {
  assert.equal(normalize.call("e\u0301"), "\u00e9");
  assert.throws(() => normalize.call("a", "nfc"), RangeError);
  assert.throws(() => normalize.call(null), TypeError);
});
