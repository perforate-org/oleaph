/**
 * People who sign in with Oleaph ID in a real browser, at apps of a real node.
 *
 * `apps/id/build.sh` builds the app first. `CHROME_BIN` may name the browser, as
 * for the signer's tests, and with `SHOTS` the pages are pictured into that directory.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:net";
import { join } from "node:path";
import { after, before, test } from "node:test";

import { type Browser, type BrowserContext, type CDPSession, type Page, chromium } from "playwright-core";
import { rolldown } from "rolldown";

import type { Brand } from "../../js/src/index.ts";
import { APP, Node } from "../../../../crates/access/http/js/test/node.ts";

declare global {
  /** The package `@oleaph/id`, as the apps' pages load it. */
  var oleaph: typeof import("../../js/src/index.ts");
}

const ID = new URL("../../app/target/oleaph-id.wasm", import.meta.url).pathname;

let node: Node;
let browser: Browser;
let script: string;
let port: number;

/** The origin of `app` in `space`. */
const originOf = (app: string, space: string): string => `http://${app}.${space}.localhost:${port}`;

/** A port that nothing listens at. */
async function freePort(): Promise<number> {
  const server = createServer().listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  server.close();
  await once(server, "close");
  assert.ok(address !== null && typeof address === "object");
  return address.port;
}

before(async () => {
  const input = new URL("../../js/src/index.ts", import.meta.url).pathname;
  const bundle = await rolldown({ input, platform: "browser" });
  const { output } = await bundle.generate({ format: "iife", name: "oleaph" });
  script = output[0].code;
  const executablePath = process.env["CHROME_BIN"];
  browser = await chromium.launch(executablePath === undefined ? {} : { executablePath });
  port = await freePort();
  const at = ["--http", `127.0.0.1:${port}`, "--http-apps", `http://localhost:${port}`];
  node = await Node.bare(...at);
  await node.install("default", "id", ID);
  for (const space of ["shop", "bank"]) {
    await node.say(`space ${space} cft`, "ok");
    await node.install(space, "web", APP);
    await node.say(`sign-ins ${space} 0/id`, "ok");
  }
});

after(async () => {
  await browser?.close();
  await node?.[Symbol.asyncDispose]();
});

/** A device: a browser, and the passkeys that it has wherever it asks for one. */
class Device {
  readonly context: BrowserContext;
  #sessions: (readonly [CDPSession, string])[] = [];

  constructor(context: BrowserContext) {
    this.context = context;
  }

  static async new(): Promise<Device> {
    const context = await browser.newContext({ locale: "en-US" });
    context.setDefaultTimeout(8_000);
    await context.addInitScript(`${script}\nglobalThis.oleaph = oleaph;`);
    return new Device(context);
  }

  /** Gives `page` the passkeys made so far. */
  async equip(page: Page): Promise<Page> {
    const devtools = await this.context.newCDPSession(page);
    await devtools.send("WebAuthn.enable");
    const { authenticatorId } = await devtools.send("WebAuthn.addVirtualAuthenticator", {
      options: {
        protocol: "ctap2",
        transport: "internal",
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    });
    for (const credential of await this.#passkeys()) {
      await devtools.send("WebAuthn.addCredential", { authenticatorId, credential });
    }
    this.#sessions.push([devtools, authenticatorId]);
    return page;
  }

  #kept: Awaited<ReturnType<Device["passkeysOf"]>> = [];

  async passkeysOf([devtools, authenticatorId]: readonly [CDPSession, string]) {
    return (await devtools.send("WebAuthn.getCredentials", { authenticatorId })).credentials;
  }

  async #passkeys() {
    const last = this.#sessions.at(-1);
    if (last !== undefined) {
      // A window that closed has none to tell of any more.
      this.#kept = await this.passkeysOf(last).catch(() => this.#kept);
    }
    return this.#kept;
  }

  /** Opens a page at `url`. */
  async open(url: string): Promise<Page> {
    const page = await this.equip(await this.context.newPage());
    await page.goto(url);
    return page;
  }

  /** Has `page` sign in, and does `act` in the window: who the app is told calls. */
  async signIn(
    page: Page,
    act: (window: Page) => Promise<void>,
    brand: Brand = {},
  ): Promise<string> {
    const opening = this.context.waitForEvent("page");
    await page.evaluate(({ url, brand }) => {
      const button = document.createElement("button");
      button.id = "sign-in";
      button.onclick = () => {
        const signing = new oleaph.OleaphId({ url, brand }).signIn();
        Object.assign(globalThis, { signing: signing.catch((error: Error) => error.name) });
      };
      document.querySelector("#sign-in")?.remove();
      document.body.prepend(button);
    }, { url: originOf("id", "default"), brand });
    await page.click("#sign-in");
    const window = await this.equip(await opening);
    await act(window).catch(async (error: unknown) => {
      const shown = await window.innerText("body").catch(() => "nothing");
      throw new Error(`the window shows: ${shown}`, { cause: error });
    });
    const failed = await page.evaluate(async () => {
      const ended: unknown = await (globalThis as unknown as { signing: unknown }).signing;
      return typeof ended === "string" ? ended : undefined;
    });
    return failed ?? callerAt(page);
  }
}

/** What the app of `page` says of who calls, or the status it refuses them with. */
async function callerAt(page: Page): Promise<string> {
  return page.evaluate(async (url) => {
    const signer = await new oleaph.OleaphId({ url }).signedIn();
    const answer = await signer?.fetch("/caller");
    return answer?.ok === true ? answer.text() : `${answer?.status}`;
  }, originOf("id", "default"));
}

const press = async (page: Page, name: string): Promise<void> =>
  page.getByRole("button", { name, exact: true }).first().click();

async function picture(page: Page, name: string): Promise<void> {
  const directory = process.env["SHOTS"];
  if (directory !== undefined) {
    await page.screenshot({ path: join(directory, `${name}.png`), fullPage: true });
  }
}

/** Waits until `page`'s app refuses whoever signed in: nodes remember a word for ten seconds. */
async function refused(page: Page): Promise<void> {
  const end = Date.now() + 15_000;
  while ((await callerAt(page)) !== "401") {
    assert.ok(Date.now() < end, "the app still takes them");
    await page.waitForTimeout(200);
  }
}

test("people sign in with one passkey, as somebody else to each space", async () => {
  const device = await Device.new();
  const shop = await device.open(`${originOf("web", "shop")}/`);
  const ann = await device.signIn(shop, async (window) => {
    await window.getByText(`web.shop.localhost:${port}`).waitFor();
    await picture(window, "stranger");
    await press(window, "Create an account");
  });
  assert.match(ann, /principal|\[/);

  // The browser remembers the account, and the page who signed in.
  const again = await device.signIn(shop, async (window) => press(window, "Continue"));
  assert.equal(again, ann);
  await shop.reload();
  assert.equal(await callerAt(shop), ann);

  const bank = await device.open(`${originOf("web", "bank")}/`);
  const other = await device.signIn(bank, async (window) => {
    await window.getByRole("button", { name: "Continue", exact: true }).waitFor();
    await picture(window, "known");
    await press(window, "Continue");
  });
  assert.match(other, /principal|\[/);
  assert.notEqual(other, ann);

  const newcomer = await device.signIn(shop, async (window) => {
    await window.getByRole("button", { name: "Start a new account" }).waitFor();
    await picture(window, "choice");
    await press(window, "Start a new account");
  });
  assert.notEqual(newcomer, ann);

  const account = await device.open(`${originOf("id", "default")}/`);
  await account.getByText("Ways to sign in").waitFor();
  await picture(account, "account");
  assert.equal(await account.locator("section.way").count(), 2, "a passkey, and the browser");
  await press(account, "Sign out everywhere");
  await account.getByRole("button", { name: "Sign out everywhere" }).waitFor({ state: "detached" });
  await Promise.all([refused(shop), refused(bank)]);
  await device.context.close();
});

test("a closed window signs nobody in", async () => {
  const device = await Device.new();
  const shop = await device.open(`${originOf("web", "shop")}/`);
  const ended = await device.signIn(shop, async (window) => press(window, "Cancel"));
  assert.equal(ended, "Cancelled");
  await device.context.close();
});

test("another device joins an account, and a recovery code brings it back", async () => {
  const device = await Device.new();
  const account = await device.open(`${originOf("id", "default")}/`);
  await press(account, "Create an account");
  await account.getByText("Ways to sign in").waitFor();

  await press(account, "Add another device");
  await account.getByText("Open this link").waitFor();
  await picture(account, "device");
  const link = await account.getByLabel("Add another device").inputValue();
  const phone = await Device.new();
  const joined = await phone.open(link);
  await picture(joined, "join");
  assert.ok(!joined.url().includes("join"), "the address keeps no secret");
  await press(joined, "Add");
  await joined.getByText("Ways to sign in").waitFor();
  assert.equal(await joined.locator("section.way").count(), 4);

  const late = await (await Device.new()).open(link);
  await press(late, "Add");
  await late.getByText("This link is no longer valid.").waitFor();

  await press(account, "Done");
  await press(account, "Create a recovery code");
  await picture(account, "code");
  const code = await account.locator("output").innerText();

  const found = await Device.new();
  const recovered = await found.open(`${originOf("id", "default")}/`);
  await press(recovered, "Use a recovery code");
  await recovered.getByLabel("Recovery code").fill(code.toLowerCase());
  await press(recovered, "Continue");
  await press(recovered, "Add a passkey");
  await recovered.getByText("Choose what stays").waitFor();
  await picture(recovered, "keep");
  await press(recovered, "Keep these only");
  await recovered.getByText("Ways to sign in").waitFor();
  assert.equal(await recovered.locator("section.way").count(), 2);

  // The browsers that it did not keep know of no account.
  await joined.reload();
  await joined.getByRole("button", { name: "Create an account" }).waitFor();
  for (const each of [device, phone, found]) {
    await each.context.close();
  }
});

test("the window wears the colour and the logo of the app, under which its domain stays", async () => {
  const device = await Device.new();
  const shop = await device.open(`${originOf("web", "shop")}/`);
  const drawn = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 40" width="40" height="40"><circle cx="20" cy="20" r="20" fill="#0f766e"/></svg>`;
  const logo = `data:image/svg+xml,${encodeURIComponent(drawn)}`;
  const seen = async (window: Page): Promise<void> => {
    await window.getByText(`web.shop.localhost:${port}`).waitFor();
    const look = window.getByRole("button", { name: "Continue with a passkey" });
    const { color, backgroundColor } = await look.evaluate((each) => {
      const { color, backgroundColor } = getComputedStyle(each);
      return { color, backgroundColor };
    });
    assert.deepEqual([color, backgroundColor], ["rgb(255, 255, 255)", "rgb(15, 118, 110)"]);
    assert.equal(await window.locator("img.logo").evaluate((each) => each.clientHeight), 40);
    await picture(window, "brand");
    await press(window, "Cancel");
  };
  assert.equal(await device.signIn(shop, seen, { color: "#0f766e", logo }), "Cancelled");
});
