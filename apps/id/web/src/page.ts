/** What the pages are made of: elements, whose text is only ever text. */

export type Part = Node | string | undefined;

/** An element `name` of the class `kind`, with `parts` in it. */
export function element<Name extends keyof HTMLElementTagNameMap>(
  name: Name,
  kind: string,
  ...parts: readonly Part[]
): HTMLElementTagNameMap[Name] {
  const made = document.createElement(name);
  if (kind !== "") {
    made.className = kind;
  }
  made.append(...parts.filter((part) => part !== undefined));
  return made;
}

/** What a button looks like. */
export type Look = "first" | "second" | "quiet" | "danger";

/**
 * A button that says `text` and does `act`. While it does, no button of the page
 * can be pressed; why it failed is said below.
 */
export function button(look: Look, text: string, act: () => Promise<void>): HTMLButtonElement {
  const made = element("button", look, text);
  made.type = "button";
  made.addEventListener("click", () => void pressed(made, act));
  return made;
}

/** What to say of an error: nothing of one that the person made by changing their mind. */
export type Explain = (error: unknown) => string | undefined;

let explain: Explain = String;

/** Has errors be told of as `how` says. */
export function explainErrors(how: Explain): void {
  explain = how;
}

async function pressed(button: HTMLButtonElement, act: () => Promise<void>): Promise<void> {
  const buttons = [...document.querySelectorAll("button")].filter((each) => !each.disabled);
  document.querySelector("[role=alert]")?.remove();
  buttons.forEach((each) => (each.disabled = true));
  try {
    await act();
  } catch (error) {
    const why = explain(error);
    if (why !== undefined) {
      const said = element("p", "wrong", why);
      said.role = "alert";
      // What it did may have shown something else before it failed.
      if (button.isConnected) {
        button.after(said);
      } else {
        document.querySelector("main")?.append(said);
      }
    }
  } finally {
    buttons.forEach((each) => (each.disabled = false));
  }
}

/** How long what just came up takes no clicks, in milliseconds. */
const SETTLES = 500;

let isGuarded = false;
let held: ReturnType<typeof setTimeout> | undefined;

/** Has the page take no clicks for a moment: one on its way was meant for another window. */
function hold(): void {
  const main = document.querySelector("main");
  if (main !== null) {
    main.inert = true;
    clearTimeout(held);
    held = setTimeout(() => (main.inert = false), SETTLES);
  }
}

/**
 * From now on, takes no clicks for a moment after something new is shown, or the
 * window comes to the front. A page that has its visitor click twice, and closes
 * itself or moves away in between, would have the second click land here.
 */
export function guardClicks(): void {
  isGuarded = true;
  globalThis.addEventListener("focus", hold);
}

/** Shows `parts`, and nothing else. */
export function show(...parts: readonly Part[]): void {
  const main = document.querySelector("main");
  main?.replaceChildren(...parts.filter((part) => part !== undefined));
  if (isGuarded) {
    hold();
  }
}
