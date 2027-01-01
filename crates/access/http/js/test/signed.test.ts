/** What the page signs, against the file `oleaph-http`'s tests read too. */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { mock, test } from "node:test";

import { sha256 } from "@noble/hashes/sha2.js";

import { type Bytes, base64, hex, utf8 } from "../src/bytes.ts";
import { SessionKey, Signer, newVoucher, principalOf, signOut, signedIn, voucherId } from "../src/index.ts";
import { signerOf } from "../src/internet-identity.ts";
import { challengeOf } from "../src/passkey.ts";
import { ofSpki, spki } from "../src/public.ts";
import { lineOf, signedLineOf } from "../src/signer.ts";
import { Frames } from "../src/socket.ts";

interface Signed {
  readonly seed: number;
  readonly now: number;
  readonly expiry: number;
  readonly principal: string;
  readonly delegation: { readonly expiration: string; readonly challenge: string };
  readonly voucher: { readonly secret: string; readonly id: string };
  readonly word: {
    readonly issuer: string;
    readonly audience: string;
    readonly person: number;
    readonly until: number;
    readonly principal: string;
    readonly chain: string;
    readonly left: string;
  };
  readonly request: {
    readonly method: string;
    readonly host: string;
    readonly target: string;
    readonly headers: [string, string][];
    readonly body: string;
  };
  readonly sent: Readonly<Record<string, string>>;
  readonly socket: {
    readonly target: string;
    readonly nonce: string;
    readonly said: readonly string[];
    readonly close: readonly [number, string];
    readonly id: string;
    readonly frames: readonly string[];
  };
}

const file = new URL("../../tests/signed.json", import.meta.url);
const signed: Signed = JSON.parse(readFileSync(file, "utf8"));

const key = await SessionKey.ofSeed(new Uint8Array(32).fill(signed.seed));
const signer = Signer.of(key);
const { request } = signed;
const url = `https://${request.host}${request.target}`;

function digest(bytes: Bytes): string {
  return hex(sha256(bytes));
}

mock.timers.enable({ apis: ["Date"], now: signed.now });

test("a key names its caller, and a passkey lets it speak", () => {
  assert.equal(signer.principal, signed.principal);
  assert.deepEqual(ofSpki("ml-dsa-65", spki(key.public)), key.public);
  const { expiration, challenge } = signed.delegation;
  assert.equal(hex(challengeOf(key.public, BigInt(expiration))), challenge);
});

test("an app's word lets a key speak, until it signs out", async (context) => {
  const { issuer, audience, person, until, principal, chain, left } = signed.word;
  const word = { issuer, audience, person: new Uint8Array(32).fill(person), until };
  const someone = signedIn(key, word);
  assert.equal(someone.principal, principal);
  assert.equal(someone.expires?.getTime(), until);
  assert.equal(digest(someone.speaking.chain), chain);
  const asked = context.mock.method(globalThis, "fetch", () => Promise.resolve(new Response(null, { status: 204 })));
  assert.equal(await signOut(someone, "https://shop.example/_signout"), true);
  assert.equal(digest(asked.mock.calls[0]?.arguments[1]?.body as Bytes), left);
  await assert.rejects(signOut(signer), TypeError);
  assert.throws(() => signedIn(key, { ...word, audience: "shop" }), TypeError);
});

test("a voucher's id is the hash of its secret, which is another each time", () => {
  const { secret, id } = signed.voucher;
  assert.equal(hex(voucherId(secret)), id);
  const [one, other] = [newVoucher(), newVoucher()];
  assert.deepEqual(voucherId(one.secret), one.id);
  assert.notEqual(one.secret, other.secret);
  assert.match(one.secret, /^[\w-]{43}$/);
});

test("a request is signed", async () => {
  const { method, headers, body } = request;
  const sent = await signer.request(`${url}#part`, { method, headers, body });
  assert.equal(sent.headers.get("oleaph-expiry"), String(signed.expiry));
  const { "oleaph-headers": covered, ...long } = signed.sent;
  assert.equal(sent.headers.get("oleaph-headers"), covered);
  for (const [name, expected] of Object.entries(long)) {
    assert.equal(digest(utf8(sent.headers.get(name) ?? "")), expected, name);
  }
  assert.equal(await sent.text(), body);
  assert.equal(sent.redirect, "error");
});

test("a request signed before is signed anew, and only one that may write gets a key", async () => {
  const read = await signer.request(await signer.request(url));
  assert.equal(read.headers.has("idempotency-key"), false);
  assert.equal(read.headers.has("oleaph-headers"), false);
  const post = (): Promise<Request> => signer.request(url, { method: "POST" });
  const [one, other] = await Promise.all([post(), post()]);
  assert.equal(one.headers.get("oleaph-headers"), "idempotency-key");
  assert.notEqual(one.headers.get("oleaph-signature"), other.headers.get("oleaph-signature"));
});

test("the line of a URL is what a browser asks for", () => {
  const lines = [
    ["https://a.example", "a.example", "/"],
    ["https://a.example:443/b?#c", "a.example", "/b?"],
    ["ws://[::1]:80/b?c=/d", "[::1]", "/b?c=/d"],
    ["http://A.example:8080/%7e?é", "a.example:8080", "/%7e?%C3%A9"],
  ] as const;
  for (const [each, ...line] of lines) {
    assert.deepEqual(lineOf(new URL(each)), line, each);
  }
});

test("the frames of a WebSocket are signed", async () => {
  const { target, nonce, said, close, id, frames } = signed.socket;
  const bytes = new Uint8Array(Buffer.from(nonce, "hex"));
  const speaking = new Frames(signer, [request.host, target], bytes);
  assert.equal(speaking.id, id);
  const made = [await speaking.opening()];
  for (const each of said) {
    made.push(await speaking.say(each));
  }
  made.push(await speaking.close(...close));
  assert.deepEqual(made.map(digest), frames);
});

test("a session that ended signs nothing", async () => {
  const ended = new Signer({ ...signer.speaking, expires: signed.now - 1 });
  await assert.rejects(ended.fetch(url), { name: "InvalidStateError" });
  assert.equal(ended.expires?.getTime(), signed.now - 1);
  assert.equal(signer.expires, undefined);
});

test("Internet Identity may let only this page's key speak, for anything", async () => {
  const ends = (milliseconds: number): string => `${BigInt(milliseconds) * 1_000_000n}`;
  const answer = (pubkey: Bytes, more: object, ...later: number[]) => ({
    publicKey: base64(utf8("the user's")),
    signerDelegation: [signed.now + 5000, ...later].map((end) => ({
      delegation: { pubkey: base64(pubkey), expiration: ends(end), ...more },
      signature: base64(utf8("signed")),
    })),
  });
  const own = spki(key.public);
  assert.equal(signerOf(key, answer(own, {})).expires?.getTime(), signed.now + 5000);
  const shorter = signerOf(key, answer(own, {}, signed.now + 3000, signed.now + 4000));
  assert.equal(shorter.expires?.getTime(), signed.now + 3000, "it ends with the first to end");
  const other = spki((await SessionKey.ofSeed(new Uint8Array(32))).public);
  const empty = { ...answer(own, {}), signerDelegation: [] };
  for (const refused of [
    answer(other, {}),
    answer(own, { targets: ["aaaaa-aa"] }),
    answer(own, { permissions: "queries" }),
    empty,
  ]) {
    assert.throws(() => signerOf(key, refused), { name: "DataError" });
  }
  assert.throws(() => signerOf(key, answer(utf8("no key"), {})), TypeError);
});

test("a key's length is checked", () => {
  assert.throws(() => ofSpki("ecdsa-p256", spki(key.public)), TypeError);
  assert.match(principalOf(key.public), /^([a-z2-7]{5}-){10}[a-z2-7]{3}$/);
});

test("at a domain of the app's own, a request is signed for the app's origin", async () => {
  const at = (origin: string): void => {
    Object.defineProperty(globalThis, "location", { configurable: true, value: new URL(origin) });
  };
  const answers: (Response | Error)[] = [];
  const asked = mock.method(globalThis, "fetch", async () => {
    const answer = answers.shift();
    if (answer instanceof Response) {
      return answer;
    }
    throw answer;
  });
  const host = async (url: string): Promise<string> => (await signedLineOf(new URL(url)))[0];
  try {
    at("https://shop.example");
    answers.push(new TypeError("offline"), new Response("site.games.apps.example:8443"));
    await assert.rejects(host("https://shop.example/a"));
    assert.equal(await host("https://shop.example/a"), "site.games.apps.example:8443");
    assert.equal(await host("wss://shop.example/room"), "site.games.apps.example:8443");
    assert.equal(asked.mock.callCount(), 2, "told once");
    assert.equal(String(asked.mock.calls[0]?.arguments[0]), "https://shop.example/.well-known/oleaph-host");
    assert.equal(await host("https://else.example/a"), "else.example");
    at("https://page.example");
    answers.push(new Response("<!doctype html>"));
    assert.equal(await host("https://page.example/a"), "page.example");
    at("https://none.example");
    answers.push(new Response("no such page", { status: 404 }));
    assert.equal(await host("https://none.example/a"), "none.example");
  } finally {
    asked.mock.restore();
    Reflect.deleteProperty(globalThis, "location");
  }
});

test("a page's requests say which version of its app the page is of", async () => {
  const sees = { document: { cookie: "a=1; oleaph-person=ann" }, location: new URL(url) };
  Object.assign(globalThis, sees);
  const asked = mock.method(globalThis, "fetch", async () => new Response(request.host));
  try {
    const said = async (to: string, headers: Record<string, string> = {}): Promise<unknown> => {
      const sent = await signer.request(to, { headers });
      return [sent.headers.get("oleaph-person"), sent.headers.get("oleaph-headers")];
    };
    const at = new URL(url);
    assert.deepEqual(await said(url), ["ann", "oleaph-person"]);
    assert.deepEqual(await said(url, { "oleaph-person": "bob" }), ["bob", "oleaph-person"]);
    const elsewhere = `${at.protocol}//elsewhere.${at.host}/`;
    assert.deepEqual(await said(elsewhere), [null, null], "another origin has its own");
    globalThis.document.cookie = "a=1";
    assert.deepEqual(await said(url), [null, null], "all get the same version");
  } finally {
    asked.mock.restore();
    Reflect.deleteProperty(globalThis, "document");
    Reflect.deleteProperty(globalThis, "location");
  }
});
