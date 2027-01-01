/**
 * Where people see their account: each way into it with the places that it signed
 * in to, on one list, and what may be added to it or taken away.
 */

import { encode } from "uqr";

import { type Account, NewPasskey, Owner, type SignIn, type Way } from "./account.ts";
import { newCode, readCode } from "./code.ts";
import { button, element, type Part, show } from "./page.ts";
import { day, words } from "./words.ts";

/** What comes before the secret in a link that adds a device. */
const JOIN = "#join=";

const title = (): HTMLElement => element("h1", "", words.title);

/** Shows the page. */
export async function accountPage(): Promise<void> {
  const { hash } = location;
  if (hash.startsWith(JOIN)) {
    // Nobody who looks at the history later finds the secret in it.
    history.replaceState(null, "", location.pathname);
    joining(hash.slice(JOIN.length));
    return;
  }
  await begin();
}

async function begin(): Promise<void> {
  const owner = await Owner.remembered();
  if (owner === undefined) {
    stranger();
  } else {
    await listing(owner);
  }
}

/** Goes on with a passkey that was `made`: some browsers want one press for each of the two. */
async function finish(made: NewPasskey, by: (made: NewPasskey) => Promise<Owner>): Promise<void> {
  const go = async (): Promise<void> => {
    const owner = await by(made);
    await owner.remember();
    await listing(owner);
  };
  show(title(), button("first", words.tryAgain, go));
  await go();
}

function stranger(): void {
  show(
    title(),
    button("first", words.goOnWithPasskey, async () => {
      const owner = await Owner.byPasskey();
      await owner.remember();
      await listing(owner);
    }),
    button("second", words.makeAccount, async () =>
      finish(await NewPasskey.make(), (made) => made.open()),
    ),
    button("quiet", words.useCode, async () => recovering()),
  );
}

/** Lets this device become a way into the account that invites it by `secret`. */
function joining(secret: string): void {
  show(
    title(),
    element("p", "", words.joinHere),
    button("first", words.join, async () =>
      finish(await NewPasskey.make(), (made) => made.join(secret)),
    ),
    button("quiet", words.cancel, begin),
  );
}

/** Asks for a recovery code, and then for a passkey and what else is to stay. */
function recovering(): void {
  const field = element("input", "");
  field.autocomplete = "off";
  field.spellcheck = false;
  field.ariaLabel = words.codeField;
  field.placeholder = words.codeField;
  show(
    title(),
    field,
    button("first", words.goOn, async () => {
      const symbols = readCode(field.value);
      if (symbols === undefined) {
        throw new Error(words.nobody);
      }
      const owner = await Owner.byCode(symbols);
      show(
        title(),
        element("p", "", words.nextPasskey),
        button("first", words.addPasskey, async () => {
          const made = await NewPasskey.make();
          const secret = await owner.invite("passkey");
          const go = async (): Promise<void> => keeping(await made.join(secret));
          show(title(), button("first", words.tryAgain, go));
          await go();
        }),
      );
    }),
    button("quiet", words.cancel, begin),
  );
  field.focus();
}

/** Lets `owner`, who comes from a recovery, say which other ways in are still theirs. */
async function keeping(owner: Owner): Promise<void> {
  const { ways } = await owner.account();
  const boxes = ways.map((way) => {
    const box = element("input", "");
    box.type = "checkbox";
    box.value = way.principal;
    box.checked = way.principal === owner.principal;
    box.disabled = box.checked;
    const label = element("label", "way", box, element("div", "", ...nameOf(way), timesOf(way)));
    return { box, label };
  });
  show(
    title(),
    element("p", "", words.keepWhich),
    ...boxes.map(({ label }) => label),
    button("first", words.keepThese, async () => {
      await owner.recover(boxes.filter(({ box }) => box.checked).map(({ box }) => box.value));
      await owner.remember();
      await listing(owner);
    }),
  );
}

function nameOf({ kind, name }: Way): readonly Part[] {
  return [element("strong", "", words[kind]), ` ${name}`];
}

/** Since when there is `way`, and when it was last used. */
function timesOf({ since, used }: Way): HTMLElement {
  const times = [`${words.since} ${day(since)}`];
  if (used !== null) {
    times.push(`${words.lastUsed} ${day(used)}`);
  }
  return element("p", "quiet", times.join(" · "));
}

/** Shows `owner` their account. */
async function listing(owner: Owner): Promise<void> {
  const account = await owner.account();
  show(
    title(),
    element("h2", "", words.ways),
    ...account.ways.map((way) => wayOf(owner, account, way)),
    element(
      "nav",
      "",
      button("second", words.addPasskey, managing(owner, addPasskey)),
      button("second", words.addDevice, managing(owner, addDevice)),
      button("second", words.makeCode, managing(owner, makeCode)),
      account.signIns.length > 0
        ? button("second", words.signOutEverywhere, async () => {
            await owner.signOut();
            await listing(owner);
          })
        : undefined,
      button("danger", words.closeAccount, managing(owner, closing)),
    ),
  );
}

/** A way into `account`, and the places that it signed in to. */
function wayOf(owner: Owner, account: Account, way: Way): HTMLElement {
  const isOwn = way.principal === owner.principal;
  const isLast =
    way.kind === "passkey" && account.ways.filter(({ kind }) => kind === "passkey").length === 1;
  const remove = async (by: Owner): Promise<void> => {
    await by.remove(way.principal);
    await (isOwn ? begin() : listing(by));
  };
  const removing = isOwn
    ? button("quiet", words.leaveDevice, async () => remove(owner))
    : button("quiet", words.remove, managing(owner, remove));
  const signIns = account.signIns.filter((each) => each.way === way.principal);
  return element(
    "section",
    "way",
    element(
      "header",
      "",
      element("span", "", ...nameOf(way)),
      isOwn ? element("span", "mark", words.thisOne) : undefined,
      isLast ? undefined : removing,
    ),
    timesOf(way),
    signIns.length > 0
      ? element("ul", "", ...signIns.map((signIn) => placeOf(owner, signIn)))
      : undefined,
  );
}

function placeOf(owner: Owner, signIn: SignIn): HTMLElement {
  return element(
    "li",
    "",
    element("div", "", signIn.domain, element("p", "quiet", day(signIn.since))),
    button("quiet", words.signOut, async () => {
      await owner.signOut(signIn);
      await listing(owner);
    }),
  );
}

/**
 * What a button does that only somebody who used a passkey may: has the browser ask
 * for one first, where `owner` is known by their browser alone.
 */
function managing(owner: Owner, act: (owner: Owner) => Promise<void>): () => Promise<void> {
  let by = owner.kind === "browser" ? undefined : owner;
  return async () => {
    if (by === undefined) {
      const picked = await Owner.byPasskey();
      const { ways } = await picked.account();
      if (!ways.some(({ principal }) => principal === owner.principal)) {
        // The passkey is of another account: that one is shown, and nothing done to it.
        await listing(picked);
        return;
      }
      by = picked;
    }
    await act(by);
  };
}

async function addPasskey(owner: Owner): Promise<void> {
  const made = await NewPasskey.make();
  const secret = await owner.invite("passkey");
  await finish(made, (each) => each.join(secret));
}

async function addDevice(owner: Owner): Promise<void> {
  const link = `${location.origin}/${JOIN}${await owner.invite("passkey")}`;
  const field = element("input", "");
  field.readOnly = true;
  field.value = link;
  field.ariaLabel = words.addDevice;
  show(
    title(),
    element("p", "", words.openThere),
    picture(link),
    field,
    button("first", words.copy, async () => navigator.clipboard.writeText(link)),
    button("quiet", words.done, async () => listing(owner)),
  );
}

/** `text` as a QR code. */
function picture(text: string): SVGSVGElement {
  const { data, size } = encode(text);
  const namespace = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(namespace, "svg");
  svg.setAttribute("viewBox", `0 0 ${size} ${size}`);
  svg.setAttribute("class", "picture");
  const dark = document.createElementNS(namespace, "path");
  const squares = data.flatMap((row, y) =>
    row.flatMap((isDark, x) => (isDark ? [`M${x} ${y}h1v1h-1z`] : [])),
  );
  dark.setAttribute("d", squares.join(""));
  svg.append(dark);
  return svg;
}

async function makeCode(owner: Owner): Promise<void> {
  const code = newCode();
  await owner.takeCode(code.replaceAll("-", ""));
  show(
    title(),
    element("p", "", words.codeIs),
    element("output", "code", code),
    button("first", words.kept, async () => listing(owner)),
  );
}

async function closing(owner: Owner): Promise<void> {
  show(
    title(),
    element("p", "", words.closing),
    button("danger", words.closeAccount, async () => {
      await owner.close();
      stranger();
    }),
    button("quiet", words.cancel, async () => listing(owner)),
  );
}
