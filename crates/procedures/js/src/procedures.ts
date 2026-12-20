/**
 * The procedures an app exports: the `call` and `catalog` of the
 * `oleaph:db` world, from a table of functions.
 *
 * ```js
 * export const { call, catalog } = procedures({ rang: (call) => "rang" });
 * ```
 */

import { Call, Failed } from "./call.ts";
import type { Card, Said } from "./cards.ts";

/** A procedure: what it replies to `call`, or a throw that fails it. */
export type Procedure = (call: Call) => Uint8Array | string;

/** The exports of an app's procedures. */
export type Exports = {
  call(name: string, prefixes: Uint8Array[], args: Uint8Array[]): Uint8Array;
  catalog(): Said[];
};

const utf8 = new TextEncoder();

/** Why a call failed, as its caller gets it. */
function failure(error: unknown): Uint8Array {
  return utf8.encode(error instanceof Error ? error.message : String(error));
}

/**
 * The exports that run the procedure of `table` each call names, and say
 * the cards of `cards`. A procedure that throws fails its call, and none
 * of its writes apply.
 */
export function procedures(table: Record<string, Procedure>, cards: Card[] = []): Exports {
  return {
    call(name, prefixes, args) {
      const procedure = Object.hasOwn(table, name) ? table[name] : undefined;
      try {
        if (procedure === undefined) {
          throw new Failed("no such procedure");
        }
        const said = procedure(new Call(name, prefixes, args));
        return typeof said === "string" ? utf8.encode(said) : said;
      } catch (error) {
        throw failure(error);
      }
    },
    catalog: () => cards.map((card) => card.said()),
  };
}
