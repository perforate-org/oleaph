/** Shows the page that the address names. */

import { Refused, type Why } from "./account.ts";
import { accountPage } from "./account-page.ts";
import { element, explainErrors, show } from "./page.ts";
import { signInPage } from "./sign-in.ts";
import { words } from "./words.ts";

const WHY: Readonly<Partial<Record<Why, string>>> = {
  stranger: words.nobody,
  missing: words.gone,
  conflict: words.lastPasskey,
  full: words.tooMany,
};

explainErrors((error) => {
  if (error instanceof Refused) {
    return WHY[error.why] ?? words.failed;
  }
  // Browsers say so where the person waves away what they are asked.
  return error instanceof DOMException && error.name === "NotAllowedError"
    ? undefined
    : words.failed;
});

document.documentElement.lang = words.tongue;
const page = location.pathname === "/sign-in" ? signInPage : accountPage;
page().catch(() => show(element("h1", "", words.title), element("p", "wrong", words.failed)));
