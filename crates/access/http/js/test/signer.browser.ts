/**
 * Pages in a real browser that sign what they send a real node.
 *
 * `npx playwright-core install chromium` fetches the browser, whose
 * version Playwright's names, unless `CHROME_BIN` names one that is here.
 * It has to make ML-DSA keys itself: Chromium 153 does not yet, 158 does.
 */

import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { type Browser, type Page, chromium } from "playwright-core";
import { rolldown } from "rolldown";

import type { SessionKey } from "../src/index.ts";
import { Node } from "./node.ts";

declare global {
  /** The package, as the test's page loads it. */
  var signing: typeof import("../src/index.ts");
}

let node: Node;
let browser: Browser;
let script: string;

before(async () => {
  const input = new URL("../src/index.ts", import.meta.url).pathname;
  const bundle = await rolldown({ input, platform: "browser" });
  const { output } = await bundle.generate({ format: "iife", name: "signing" });
  script = output[0].code;
  const executablePath = process.env["CHROME_BIN"];
  browser = await chromium.launch(executablePath === undefined ? {} : { executablePath });
  node = await Node.start();
});

after(async () => {
  await browser?.close();
  await node?.[Symbol.asyncDispose]();
});

/** Who makes the ML-DSA signatures: the browser, or the page where it cannot. */
type Maker = SessionKey["secret"]["held"];

/** A page of the app's that has the package. */
async function opened(maker: Maker): Promise<Page> {
  const page = await (await browser.newContext()).newPage();
  await page.addInitScript(`${script}\nglobalThis.signing = signing;`);
  if (maker === "page") {
    await page.addInitScript(() => {
      crypto.subtle.generateKey = (): Promise<never> =>
        Promise.reject(new DOMException("as an older browser says", "NotSupportedError"));
    });
  }
  await page.goto(`${node.origin}/default/web/`);
  return page;
}

/** What the app is told of who calls, as it shows it, of the principal `text`. */
function shown(text: string): string {
  const bits = Array.from(text.replaceAll("-", ""), (symbol) =>
    "abcdefghijklmnopqrstuvwxyz234567".indexOf(symbol).toString(2).padStart(5, "0"),
  ).join("");
  const bytes = (bits.match(/.{8}/g) ?? []).map((byte) => Number.parseInt(byte, 2));
  // The first four are a checksum.
  return `[${bytes.slice(4).join(", ")}]`;
}

for (const maker of ["browser", "page"] as const) {
  test(`an app is told who signed a request, with a key of the ${maker}'s`, async () => {
    const page = await opened(maker);
    const said = await page.evaluate(async () => {
      const { SessionKey: Key, Signer, keep } = signing;
      const key = await Key.generate();
      const signer = Signer.of(key);
      await keep("me", signer);
      const { principal } = signer;
      const caller = await (await signer.fetch("/default/web/caller")).text();
      const echo = { method: "POST", body: "héllo", headers: { "x-note": "é" } };
      const echoed = await (await signer.fetch("/default/web/echo", echo)).text();
      const count = async (): Promise<string> =>
        (await signer.fetch("/default/web/count", { method: "POST" })).text();
      const counted = await Promise.all([count(), count()]);
      const other = new Request(await signer.request("/default/web/echo", echo), { body: "other" });
      const changed = (await fetch(other)).status;
      return { held: key.secret.held, principal, caller, echoed, counted, changed };
    });
    assert.equal(said.held, maker);
    assert.ok(said.caller.includes(shown(said.principal)), said.caller);
    assert.equal(said.echoed, "héllo");
    const [one = "", other = ""] = said.counted.toSorted((a, b) => Number(a) - Number(b));
    assert.equal(Number(other) - Number(one), 1, "each counts once");
    assert.equal(said.changed, 401, "another body is not signed");

    await page.reload();
    const again = await page.evaluate(async () => {
      const { forget, recall } = signing;
      const signer = await recall("me");
      const caller = await (await signer?.fetch("/default/web/caller"))?.text();
      await forget("me");
      return { principal: signer?.principal, caller, forgotten: await recall("me") };
    });
    assert.deepEqual(again, {
      principal: said.principal,
      caller: said.caller,
      forgotten: undefined,
    });
    await page.context().close();
  });

  test(`an app is told who speaks on a WebSocket, with a key of the ${maker}'s`, async () => {
    const page = await opened(maker);
    const said = await page.evaluate(async () => {
      const { SessionKey: Key, Signer } = signing;
      const signer = Signer.of(await Key.generate());
      const socket = signer.connect("/default/web/room");
      const heard: unknown[] = [];
      const closed = new Promise<number>((resolve) => {
        socket.addEventListener("close", ({ code }) => resolve(code));
      });
      const answered = new Promise<void>((resolve) => {
        socket.addEventListener("message", ({ data }) => {
          if (heard.push(data) === 3) {
            resolve();
          }
        });
      });
      for (const each of ["one", "one", "é".repeat(200)]) {
        socket.send(each);
      }
      await Promise.race([answered, closed]);
      socket.close();
      return { principal: signer.principal, id: socket.id, heard, code: await closed };
    });
    assert.equal(said.heard.length, 3);
    for (const each of said.heard) {
      assert.ok(String(each).includes(shown(said.principal)), String(each));
    }
    assert.ok(said.id.startsWith(`${said.principal}.`));
    assert.notEqual(said.code, 1008, "each frame checked out");
    await page.context().close();
  });
}

test("a passkey signs in for a while, and the app is told of its principal", async () => {
  const page = await opened("browser");
  const devtools = await page.context().newCDPSession(page);
  await devtools.send("WebAuthn.enable");
  await devtools.send("WebAuthn.addVirtualAuthenticator", {
    options: {
      protocol: "ctap2",
      transport: "internal",
      hasResidentKey: true,
      hasUserVerification: true,
      isUserVerified: true,
      automaticPresenceSimulation: true,
    },
  });
  const said = await page.evaluate(async () => {
    const { Passkey, keep, recall } = signing;
    const made = await Passkey.create({ site: "Notes", user: "ann", algorithms: ["ecdsa-p256"] });
    const passkey = new Passkey(made.id, made.key);
    const callers: string[] = [];
    // An ECDSA signature's numbers lie in more or fewer bytes, as they come.
    for (let time = 0; time < 8; time += 1) {
      const signer = await passkey.signIn(60_000);
      await keep("me", signer);
      const kept = await recall("me");
      callers.push((await (await kept?.fetch("/default/web/caller"))?.text()) ?? "");
    }
    const ended = await passkey.signIn(-1);
    await keep("me", ended);
    return { principal: passkey.principal, callers, ended: await recall("me") };
  });
  for (const caller of said.callers) {
    assert.ok(caller.includes(shown(said.principal)), caller);
  }
  assert.equal(said.ended, undefined, "a session that ended is not recalled");
  await page.context().close();
});
