/**
 * The window that an app's page opens to sign somebody in. The page that opened
 * it sends the key that is to speak for them, and is told whose it is. Which app
 * that page is of, the browser and this page's server say, and never the page.
 */

import { NewPasskey, Owner, type Person } from "./account.ts";
import { type Brand, brandOf, wear } from "./brand.ts";
import { button, element, guardClicks, show } from "./page.ts";
import { type Place, placeAt, shareCookies } from "./place.ts";
import { day, words } from "./words.ts";

/** Who asks. */
interface Asker {
  /** The page that opened this one, and the origin that the browser says it is of. */
  readonly page: Window;
  readonly origin: string;
  readonly domain: string;
  /** What its page would have shown beside the domain. */
  readonly logo: HTMLImageElement | undefined;
  readonly space: string;
  /** The key that is to speak for the person, encoded, in hexadecimal digits. */
  readonly key: string;
  /** What this app is called, whose word the page gets. */
  readonly issuer: string;
}

/** What opens this window says, and is told: `@oleaph/id` has the other half. */
interface Message {
  readonly oleaph: "ready" | "sign-in" | "signed-in";
  readonly key?: unknown;
  readonly brand?: unknown;
}

const KEY = /^(?:[0-9a-f]{2})+$/;

/** What the page that opened this one asks, once it says so. */
async function asked(page: Window): Promise<readonly [origin: string, key: string, Brand]> {
  return new Promise((resolve) => {
    globalThis.addEventListener("message", ({ source, origin, data }: MessageEvent<Message>) => {
      if (source === page && data?.oleaph === "sign-in") {
        const { key, brand } = data;
        if (typeof key === "string" && KEY.test(key)) {
          resolve([origin, key, brandOf(brand)]);
        }
      }
    });
    // It says nothing of anybody, and whoever opened this window may know that.
    page.postMessage({ oleaph: "ready" } satisfies Message, "*");
  });
}

/** Whether a page of `origin` is one that nobody on the way could have changed. */
function isSecure(origin: URL): boolean {
  return origin.protocol === "https:" || location.protocol === "http:";
}

/** Shows the window. */
export async function signInPage(): Promise<void> {
  guardClicks();
  const page = globalThis.opener as Window | null;
  if (page === null) {
    show(element("h1", "", words.title), element("p", "", words.askedByNobody));
    return;
  }
  const [origin, key, brand] = await asked(page);
  const url = new URL(origin);
  const [own, place] = await Promise.all([placeAt(), placeAt(url.host)]);
  if (own === undefined || place === undefined || !isSecure(url)) {
    show(...heading(url.host), element("p", "wrong", words.unknownPlace), cancel());
    return;
  }
  const asker: Asker = {
    page,
    origin,
    domain: url.host,
    logo: await wear(brand),
    space: place.space,
    key,
    issuer: nameOf(own),
  };
  const owner = await Owner.remembered();
  if (owner === undefined) {
    stranger(asker);
  } else {
    await known(asker, owner);
  }
}

function nameOf({ space, app }: Place): string {
  return `${space}/${app}`;
}

/** What is said first: who asks, always by their domain. */
function heading(domain: string, logo?: HTMLImageElement): readonly HTMLElement[] {
  const said = [element("h1", "", words.signIn), element("p", "domain", domain)];
  return logo === undefined ? said : [logo, ...said];
}

function cancel(): HTMLButtonElement {
  return button("quiet", words.cancel, async () => globalThis.close());
}

/** Shows somebody whom the browser does not remember how to go on. */
function stranger(asker: Asker): void {
  show(
    ...heading(asker.domain, asker.logo),
    button("first", words.goOnWithPasskey, async () => arrived(asker, await Owner.byPasskey())),
    button("second", words.makeAccount, async () => {
      const made = await NewPasskey.make();
      const open = async (): Promise<void> => arrived(asker, await made.open());
      // Some browsers let a page ask for a passkey once for each press.
      show(...heading(asker.domain, asker.logo), button("first", words.tryAgain, open), cancel());
      await open();
    }),
    cancel(),
  );
}

/** Goes on with `owner`, who just used a passkey. */
async function arrived(asker: Asker, owner: Owner): Promise<void> {
  await owner.remember();
  const persons = await owner.persons(asker.space);
  const [same] = knownAt(asker.domain, persons);
  if (persons.length === 0 || (same !== undefined && persons.length === 1)) {
    // They pressed a button under the domain already, and there is nothing to choose.
    await give(asker, owner, same?.number);
  } else {
    choose(asker, owner, persons);
  }
}

/** Shows `owner`, whom the browser remembers, how to go on. */
async function known(asker: Asker, owner: Owner): Promise<void> {
  choose(asker, owner, await owner.persons(asker.space));
}

/** Those of `persons` that `domain` has known, the last used first. */
export function knownAt(domain: string, persons: readonly Person[]): readonly Person[] {
  return persons
    .filter(({ domains }) => domains.some((each) => shareCookies(each, domain)))
    .toSorted((one, other) => other.used - one.used);
}

/** Lets `owner` say as whom of `persons` to go on, or as somebody new. */
function choose(asker: Asker, owner: Owner, persons: readonly Person[]): void {
  const here = knownAt(asker.domain, persons);
  const others = persons.filter((each) => !here.includes(each));
  const going = (look: "first" | "second", text: string, number?: string): HTMLButtonElement =>
    button(look, text, async () => give(asker, owner, number));
  if (persons.length === 0) {
    show(...heading(asker.domain, asker.logo), going("first", words.goOn), cancel());
    return;
  }
  const row = (person: Person, text: string): HTMLElement =>
    element(
      "section",
      "choice",
      element("p", "quiet", person.domains.join(", ")),
      element("p", "quiet", `${words.lastUsed} ${day(person.used)}`),
      going("first", text, person.number),
    );
  show(
    ...heading(asker.domain, asker.logo),
    ...here.map((person) => row(person, words.goOn)),
    others.length > 0 ? element("h2", "", words.sameService) : undefined,
    ...others.map((person) => row(person, words.sameAccount)),
    going("second", words.otherAccount),
    cancel(),
  );
}

/** Signs `owner` in as `number`, or as somebody new, and tells who asked. */
async function give(asker: Asker, owner: Owner, number?: string): Promise<void> {
  const { page, origin, domain, space, key, issuer } = asker;
  const { audience, person, until } = await owner.signIn({ space, domain }, key, number);
  const told = { oleaph: "signed-in", issuer, audience, person, until } as const;
  page.postMessage(told satisfies Message, origin);
  globalThis.close();
}
