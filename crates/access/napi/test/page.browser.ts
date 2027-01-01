/**
 * A page in a real browser that asks a real node.
 *
 * `npx playwright-core install chromium` fetches the browser, whose version
 * Playwright's names, unless `CHROME_BIN` names one that is here.
 */

import assert from "node:assert/strict";
import { test } from "node:test";

import { chromium } from "playwright-core";
import { rolldown } from "rolldown";

import { connect } from "../ts/http/index.ts";
import { Node, secretOf } from "./node.ts";

declare global {
  /** What the test's page loads. */
  var loaded: typeof import("../ts/http/index.ts") & typeof import("@oleaph/signer");
}

/** Both packages as a script, as a bundler has them for a page. */
async function bundled(): Promise<string> {
  const page = new URL("page/page.ts", import.meta.url).pathname;
  const bundle = await rolldown({ input: page, platform: "browser" });
  const { output } = await bundle.generate({ format: "iife", name: "loaded", codeSplitting: false });
  return `${output[0].code}\nglobalThis.loaded = loaded;`;
}

test("a page follows and changes the graph as the user who signed in", async () => {
  const executablePath = process.env["CHROME_BIN"];
  const browser = await chromium.launch(executablePath === undefined ? {} : { executablePath });
  const node = await Node.start();
  const cluster = await connect(node.origin, { key: secretOf(node.client) });
  try {
    const db = await cluster.space();
    for (const granted of [
      "MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) WHERE p.owner = MSG_CALLER()",
      "READ ON GRAPH CURRENT_GRAPH NODES Post {title}",
      "UPDATE ON GRAPH CURRENT_GRAPH NODES Post {title} FOR (p:Post) WHERE p.owner = MSG_CALLER()",
    ]) {
      await db.gql(`GRANT ${granted} TO PUBLIC`);
    }
    const page = await browser.newPage();
    await page.addInitScript(await bundled());
    await page.goto(node.origin);
    const principal = await page.evaluate(async () => {
      const { keep, SessionKey, Signer } = loaded;
      const signer = Signer.of(await SessionKey.generate());
      await keep("me", signer);
      return signer.principal;
    });
    await db.gql("INSERT (:Post {title: 'plans', owner: $principal})", { principal });
    const shown = await page.evaluate(async () => {
      const { recall, view } = loaded;
      const signer = await recall("me");
      const titles = "MATCH (p:Post) RETURN p.title AS title";
      const mine = view("default", signer && { signer });
      const seen: unknown[] = [(await view("default").gql(titles)).rows.length];
      for await (const { rows } of mine.live.gql(titles)) {
        seen.push(rows[0]?.["title"]);
        if (seen.length === 3) break;
        await mine.gql("MATCH (p:Post) SET p.title = 'new plans'");
      }
      return seen;
    });
    assert.deepEqual(shown, [0, "plans", "new plans"]);
  } finally {
    cluster.close();
    await browser.close();
    await node[Symbol.asyncDispose]();
  }
});
