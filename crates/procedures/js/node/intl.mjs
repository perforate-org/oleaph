// `Intl` in the languages of the app, and how its numbers and dates say
// themselves in them.

import languages from "./locales.mjs";
import { intlOf } from "./intl-of.mjs";

const made = intlOf(languages);

for (const [prototype, methods] of made.methods) {
  for (const [name, value] of Object.entries(methods)) {
    Object.defineProperty(prototype, name, { value, writable: true, configurable: true });
  }
}

export const Intl = made.Intl;
