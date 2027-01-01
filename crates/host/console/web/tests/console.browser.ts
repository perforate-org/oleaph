/** The console in a browser, against a node that was built with it. */

import assert from "node:assert/strict";
import { type ChildProcess, execFileSync } from "node:child_process";
import { access, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";

import type { Browser } from "playwright-core";

import { launch, OLEAPH, run, WASM } from "./running.ts";


let dir: string;
let node: ChildProcess;
let browser: Browser;
let address: string;

before(async () => {
  dir = await mkdtemp(join(tmpdir(), "oleaph-console-"));
  ({ node, address } = await run(join(dir, "n1"), ["--listen", "127.0.0.1:0", "--redis", "127.0.0.1:0"]));
  browser = await launch();
});

after(async () => {
  await browser?.close();
  node?.kill();
  await rm(dir, { recursive: true, force: true });
});

test("a link lets a browser in, which stays signed in until it signs out", async () => {
  const context = await browser.newContext();
  const page = await context.newPage();
  const wrong: string[] = [];
  page.on("pageerror", (error) => wrong.push(error.message));
  page.on("console", (message) => {
    // The browser logs each refusal, which the console expects.
    if (message.type() === "error" && !message.text().includes("status of 403")) {
      wrong.push(message.text());
    }
  });
  const shown = (text: string) => page.getByText(text, { exact: true }).first().waitFor();

  await page.goto(address);
  await shown("Sign in");

  const [link = ""] = execFileSync(OLEAPH, ["console", join(dir, "n1")], { encoding: "utf8" }).split("\n");
  assert(link.startsWith(`${address}/#invite=`), link);
  await page.goto("about:blank");
  await page.goto(link);
  await shown("default");
  await shown("Shard 1");
  await page.getByText("Led by this node", { exact: false }).first().waitFor();
  await page.getByRole("tab", { name: "Redis" }).waitFor();
  assert(!page.url().includes("invite"), "the secret leaves the address");

  await page.getByRole("link", { name: "Logs" }).click();
  await shown("No logs yet");
  await page.getByRole("link", { name: "Events" }).click();
  await page.getByText("starts at", { exact: false }).first().waitFor();
  await page.goBack();
  await shown("No logs yet");
  await page.goBack();
  await shown("Shard 1");

  // Each page has an address of its own, which stays over a reload and which the browser goes back from.
  await page.getByRole("link", { name: "Nodes" }).click();
  await shown("Node 1");
  await shown("Holds 2");
  await page.getByRole("link", { name: "Shards" }).click();
  await shown("Keys: All");
  await page.reload();
  await shown("Keys: All");
  await page.goBack();
  await shown("Holds 2");
  await page.goBack();
  await shown("Shard 1");

  // The link is spent: another browser gets nowhere with it.
  const other = await (await browser.newContext()).newPage();
  await other.goto(link);
  await other.getByText("Sign in", { exact: true }).waitFor();
  await other.getByText("was used", { exact: false }).waitFor();

  await page.getByRole("button", { name: /^Operator/ }).click();
  await page.getByText("Sign out", { exact: true }).click();
  await shown("Sign in");
  assert.deepEqual(wrong, []);
});

test("an operator sees what puts an app, and is told why a repository was not linked", async () => {
  const page = await browser.newPage();
  const shown = (text: string) => page.getByText(text, { exact: true }).first().waitFor();
  const [link = ""] = execFileSync(OLEAPH, ["console", join(dir, "n1")], { encoding: "utf8" }).split("\n");
  await page.goto(link);
  await page.getByRole("link", { name: "Apps" }).click();
  await shown("No apps");
  const jobs = "github https://token.actions.githubusercontent.com 1296269 583231 .github/workflows/shop.yml";
  node.stdin?.write(`publishers default add shop ${jobs} live branch:main\n`);
  await page.getByRole("link", { name: "shop" }).click();
  await shown("Repository 1296269");
  await shown("Branch main");
  await shown("No version");

  // An app has an address of its own, too.
  await page.reload();
  await shown("Repository 1296269");
  await page.getByRole("button", { name: "Link repository" }).click();
  await page.getByRole("textbox", { name: "URL", exact: true }).fill("https://github.com/octocat/shop");
  await page.getByRole("textbox", { name: "Cluster URL" }).fill("http://db.example.com");
  await page.getByRole("button", { name: "Link", exact: true }).click();
  await shown("Not linked");
  await page.getByText("not https://<host>", { exact: false }).waitFor();
});

test("an operator moves a version on its way to everybody, and stops it", async () => {
  const page = await browser.newPage();
  const shown = (text: string) => page.getByText(text, { exact: true }).first().waitFor();
  const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
  const [link = ""] = execFileSync(OLEAPH, ["console", join(dir, "n1")], { encoding: "utf8" }).split("\n");
  node.stdin?.write(`install default site ${join(WASM, "web-guest.wasm")}\n`);
  await page.goto(link);
  await page.getByRole("link", { name: "Apps" }).click();
  await page.getByRole("link", { name: "site" }).click();
  // No version is tried of an app that is not set up yet.
  const candidate = page.getByText("Candidate", { exact: true }).first();
  for (let left = 30; left > 0 && !(await candidate.isVisible()); left -= 1) {
    node.stdin?.write(`try default site ${join(WASM, "guest.wasm")}\n`);
    await candidate.waitFor({ timeout: 1_000 }).catch(() => undefined);
  }
  await shown("Candidate");
  const versions = await page.getByText(/^[0-9a-f]{12}$/).allTextContents();
  const tried = versions.find((version) => version !== versions[0]);
  node.stdin?.write(`rollout default site begin ${tried} 5% 1h, 50% 2h\n`);
  await shown("Rolling out");
  await press("Go to 50%");
  await shown("Rolled out to 50%");
  await press("Hold");
  await shown("Held");
  await press("Resume");
  await page.getByRole("button", { name: "Go to Everyone", exact: true }).waitFor();
  await press("Abort");
  await page.getByRole("button", { name: /^Abort [0-9a-f]+$/ }).click();
  await shown("Stopped");
  await page.getByText("Rollout", { exact: true }).waitFor({ state: "detached" });
});

test("an operator asks a graph that they were granted to see, and follows its edges", async () => {
  const page = await browser.newPage();
  const shown = (text: string) => page.getByText(text, { exact: true }).first().waitFor();
  const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
  const [link = ""] = execFileSync(OLEAPH, ["console", join(dir, "n1")], { encoding: "utf8" }).split("\n");
  const others = await readdir(join(dir, "n1", "console", "operators")).catch((): string[] => []);
  await page.goto(link);
  await page.getByRole("link", { name: "Graph" }).click();
  await shown("No access");
  // An owner grants it to the browser, which the node keeps a file of.
  const kept = join(dir, "n1", "console", "operators");
  const who = (await readdir(kept)).find((name) => !others.includes(name));
  const grants = ["MATCH", "READ"]
    .flatMap((may) => ["NODES", "EDGES"].map((of) => `GRANT ${may} ON GRAPH CURRENT_GRAPH ${of} *`))
    .map((what) => `gql default ${what} TO PRINCIPAL '${who}'`)
    .join("\n");
  const made = "(:Person {name: 'Ada', born: 1815})-[:KNOWS]->(:Person {name: 'Charles', born: 1791})";
  node.stdin?.write(`gql default INSERT ${made}\n${grants}\n`);
  await press("Show Person");
  await press("Person Ada");
  await shown("1815");
  await press("Expand");
  await page.getByRole("menuitem", { name: "KNOWS" }).click();
  await press("Person Charles");
  await shown("1791");
  await page.getByRole("tab", { name: "SQL" }).click();
  await page.getByRole("textbox", { name: "Query" }).fill('SELECT name, born FROM "Person" ORDER BY born');
  await press("Run");
  await page.getByText("1791", { exact: true }).waitFor();
});

test("an operator makes a GitHub App, and is told why the node did not take it", async () => {
  const page = await browser.newPage();
  const shown = (text: string | RegExp) => page.getByText(text).first().waitFor();
  const posted: { url: string; manifest: string }[] = [];
  // GitHub, which sends the browser back with a code that it never gave.
  await page.context().route("https://github.com/**", async (route) => {
    const url = new URL(route.request().url());
    posted.push({ url: url.pathname, manifest: new URLSearchParams(route.request().postData() ?? "").get("manifest") ?? "" });
    const back = `${address}/?code=c0de&state=${url.searchParams.get("state")}`;
    // The console's policy lets its form lead nowhere else, so this is a page of its own, as GitHub's is.
    await route.fulfill({ contentType: "text/html", body: `<a href="${back}">Create</a>` });
  });
  const [link = ""] = execFileSync(OLEAPH, ["console", join(dir, "n1")], { encoding: "utf8" }).split("\n");
  await page.goto(link);
  await page.getByRole("link", { name: "GitHub" }).click();
  await shown("Not connected");
  await page.getByRole("textbox", { name: "Organization" }).fill("acme");
  await page.getByRole("button", { name: "Connect GitHub" }).click();
  await page.getByRole("link", { name: "Create" }).click();
  await shown(/^GitHub (could not be asked|does not know the app|answered)/);
  assert.equal(page.url(), `${address}/#default/github`, "the code leaves the address");
  assert.equal(posted[0]?.url, "/organizations/acme/settings/apps/new");
  assert.equal(JSON.parse(posted[0]?.manifest ?? "").redirect_url, `${address}/`);
  await page.getByRole("button", { name: "Start again" }).click();
  await shown("Connect GitHub");

  // One that the node has, but whose key is none.
  const kept = join(dir, "n1", "github.json");
  await writeFile(kept, JSON.stringify({ slug: "oleaph-1f", client_id: "Iv23", pem: "odd" }));
  await page.reload();
  await shown("No answer from GitHub");
  await page.getByRole("button", { name: "Disconnect" }).click();
  await page.getByRole("button", { name: "Disconnect" }).last().click();
  await shown("Not connected");
  await assert.rejects(access(kept), "the node forgot it");
});

test("what was seen stays while the node is away", async () => {
  const page = await browser.newPage();
  const [link = ""] = execFileSync(OLEAPH, ["console", join(dir, "n1")], { encoding: "utf8" }).split("\n");
  await page.goto(link);
  await page.getByText("Shard 1", { exact: true }).waitFor();
  node.kill("SIGKILL");
  await page.getByText("No response", { exact: false }).waitFor();
  await page.getByText("Shard 1", { exact: true }).waitFor();
});
