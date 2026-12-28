/**
 * What an app does once, as it is installed in a space for the first time and
 * before it takes a call.
 */

import type { JsonValue } from "@oleaph/data";

import { Failed } from "./call.ts";
import { Card } from "./cards.ts";
import { answering } from "./procedures.ts";

/** The procedure that the database calls to set up an app: no one else may. */
const PROCEDURE = "oleaph:setup";

/**
 * Sets up the app, given what whoever installs it says of the space:
 * `undefined` unless they said anything. Where it throws, the app is not
 * installed, and nothing that it wrote is kept.
 */
export type Setup<Config = JsonValue | undefined> = (config: Config) => void;

const utf8 = new TextDecoder("utf-8", { fatal: true });

/** Has the database call `setup` before the app's first call. */
export function setUpBy(setup: Setup<never>): void {
  answering(
    (name, [config]) => {
      if (name !== PROCEDURE) return undefined;
      const said = config === undefined || config.length === 0 ? undefined : JSON.parse(utf8.decode(config));
      const ended: unknown = setup(said as never);
      if (ended instanceof Promise) {
        throw new Failed("the app's setup is async: nothing waits for what it has yet to do");
      }
      return "";
    },
    Card.update(PROCEDURE, "Sets up the app."),
  );
}
