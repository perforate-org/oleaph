/** What the pages work out without a server. */

import assert from "node:assert/strict";
import { test } from "node:test";

import { nameOfBrowser, type Person } from "../src/account.ts";
import { brandOf, inkOn } from "../src/brand.ts";
import { keyOfCode, newCode, readCode } from "../src/code.ts";
import { placeIn, shareCookies } from "../src/place.ts";
import { knownAt } from "../src/sign-in.ts";
import { wordsIn } from "../src/words.ts";

test("the window wears only what it can show", () => {
  const logo = new Blob(["<svg/>"], { type: "image/svg+xml" });
  assert.deepEqual(brandOf({ color: "#0F766e", logo }), { color: "#0F766e", logo });
  const large = new Blob([new Uint8Array(256 * 1024 + 1)], { type: "image/png" });
  const page = new Blob(["<p>"], { type: "text/html" });
  for (const said of [undefined, null, "#0f766e", { color: "red", logo: large }, { logo: page }]) {
    assert.deepEqual(brandOf(said), {});
  }
});

test("what a button says is read on any colour", () => {
  assert.equal(inkOn("#0f766e"), "#ffffff");
  assert.equal(inkOn("#ffd60a"), "#000000");
  assert.equal(inkOn("#000000"), "#ffffff");
  assert.equal(inkOn("#ffffff"), "#000000");
});

test("a recovery code is read however it is typed, and stands for one key", async () => {
  const code = newCode();
  assert.match(code, /^(?:[0-9A-HJKMNP-TV-Z]{4}-){7}[0-9A-HJKMNP-TV-Z]{4}$/);
  const symbols = code.replaceAll("-", "");
  const typed = ` ${code.toLowerCase().replaceAll("1", "l").replaceAll("0", "o")} `;
  assert.equal(readCode(typed), symbols);
  assert.equal(readCode(code.slice(1)), undefined);
  assert.equal(readCode(`${code.slice(1)}U`), undefined);
  const [one, same, other] = await Promise.all([
    keyOfCode(symbols),
    keyOfCode(symbols),
    keyOfCode(newCode()),
  ]);
  assert.deepEqual(one.public, same.public);
  assert.notDeepEqual(one.public, other.public);
});

test("a place is a space and an app", () => {
  assert.deepEqual(placeIn("7/shop"), { space: "7", app: "shop" });
  for (const text of ["", "7", "7/", "/shop", "7/shop/x", "no app is served"]) {
    assert.equal(placeIn(text), undefined, text);
  }
});

test("only a domain within another shares its cookies", () => {
  assert.ok(shareCookies("shop.example", "shop.example"));
  assert.ok(shareCookies("pay.shop.example", "shop.example"));
  assert.ok(shareCookies("shop.example", "pay.shop.example"));
  for (const other of ["a.example", "myshop.example", "shop.example.evil"]) {
    assert.ok(!shareCookies("shop.example", other), other);
  }
  assert.ok(!shareCookies("a.shop.example", "b.shop.example"));
});

test("a domain is offered those who used it, the last one first", () => {
  const person = (number: string, domains: readonly string[], used: number): Person => ({
    number,
    domains,
    since: 0,
    used,
  });
  const persons = [
    person("one", ["shop.example"], 1),
    person("two", ["other.example"], 3),
    person("three", ["shop.example", "other.example"], 2),
  ];
  const offered = knownAt("shop.example", persons).map(({ number }) => number);
  assert.deepEqual(offered, ["three", "one"]);
});

test("the words are in the first language that there are any in", () => {
  assert.equal(wordsIn(["fr", "ja-JP", "en"]).tongue, "ja");
  assert.equal(wordsIn(["fr"]).tongue, "en");
});

test("a browser is called what people call it", () => {
  const apple = "Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) AppleWebKit/605.1.15";
  assert.equal(nameOfBrowser(`${apple} Version/19.0 Mobile/15E148 Safari/604.1`), "Safari, iPhone");
  const chrome = "Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 Chrome/159.0 Safari/537.36";
  assert.equal(nameOfBrowser(chrome), "Chrome, Windows");
  assert.equal(nameOfBrowser(`${chrome} Edg/159.0`), "Edge, Windows");
});
