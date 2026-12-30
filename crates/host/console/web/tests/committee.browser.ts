/** The console of a node that keeps a BFT space. */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createSocket } from "node:dgram";
import { once } from "node:events";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { launch, OLEAPH, run, WASM } from "./running.ts";

const oleaph = (...args: string[]) => execFileSync(OLEAPH, args, { encoding: "utf8" }).trim();

/** An address that nothing listens at: a charter names one before its node runs. */
async function free(): Promise<string> {
  const socket = createSocket("udp4").bind(0, "127.0.0.1");
  await once(socket, "listening");
  const { port } = socket.address();
  socket.close();
  return `127.0.0.1:${port}`;
}

test("an operator sees the apps that a committee keeps, and what its controller did", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "oleaph-committee-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const [n1, client, charter] = [join(dir, "n1"), join(dir, "client"), join(dir, "charter")];
  const listen = await free();
  const controller = oleaph("key", client, "--caller");
  const member = `member 1 ${listen} ${oleaph("key", n1)} ${oleaph("key", n1, "--vote", "40")} alice`;
  await writeFile(charter, `shard 40\nspace 7 ledger\ncontroller ${controller}\n${member}\n`);
  const { node, address } = await run(n1, ["--listen", listen, "--client", oleaph("key", client), "--bft", charter]);
  t.after(() => node.kill());
  const browser = await launch();
  t.after(() => browser.close());

  const page = await browser.newPage();
  const shown = (text: string) => page.getByText(text, { exact: true }).first().waitFor();
  const [link = ""] = oleaph("console", n1).split("\n");
  await page.goto(link);
  await shown("default");
  await page.goto(`${address}/#ledger/apps`);
  await shown("No apps");
  await shown("Node 1");
  assert.equal(await page.getByRole("button", { name: "Link repository" }).count(), 0);

  const apps = (...rest: string[]) =>
    oleaph("apps", "--dir", client, "--charter", charter, "--space", "ledger", ...rest);
  apps("install", "shop", join(WASM, "web-guest.wasm"));
  apps("try", "shop", join(WASM, "asking.wasm"));
  await page.getByRole("link", { name: "shop" }).click();
  await shown("Candidate");
  await shown("Publishers");
  await page.getByText(`Controller ${controller.slice(0, 11)}`, { exact: false }).first().waitFor();
});
