/**
 * The procedures an app exports: the `call` and `catalog` of the
 * `oleaph:db` world, from a table of functions.
 *
 * ```js
 * export const { call, catalog } = procedures({ rang: (call) => "rang" });
 * ```
 */

import { begin } from "./build.ts";
import { Call, Failed } from "./call.ts";
import type { Card, Said } from "./cards.ts";
import { limitCards } from "./requests.ts";
import { checkVersions } from "./versions.ts";

/** A procedure: what it replies to `call`, or a throw that fails it. */
export type Procedure = (call: Call) => Uint8Array | string;

/** The exports of an app's procedures. */
export type Exports = {
  call(name: string, prefixes: Uint8Array[], args: Uint8Array[]): Uint8Array;
  catalog(): Said[];
};

const utf8 = new TextEncoder();

/** What answers a call before the table: its reply, or `undefined` if not its. */
type Answering = (name: string, args: readonly Uint8Array[]) => string | Uint8Array | undefined;

/** What answers calls the SDK makes itself, such as a job's timers. */
const answerers: Answering[] = [];

/** The cards of those of them that the database is to know. */
const known: Card[] = [];

/** Answers the calls `answerer` says are its, before any table does, and says `cards`. */
export function answering(answerer: Answering, ...cards: Card[]): void {
  answerers.push(answerer);
  known.push(...cards);
}

/** The reply of the SDK's own procedure `name`, if it is one. */
export function answered(name: string, args: Uint8Array[]): string | Uint8Array | undefined {
  for (const answerer of answerers) {
    const said = answerer(name, args);
    if (said !== undefined) {
      return said;
    }
  }
  return undefined;
}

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
      begin();
      const procedure = Object.hasOwn(table, name) ? table[name] : undefined;
      try {
        const own = answered(name, args);
        if (own !== undefined) {
          return typeof own === "string" ? utf8.encode(own) : own;
        }
        if (procedure === undefined) {
          throw new Failed("no such procedure");
        }
        const said = procedure(new Call(name, prefixes, args));
        return typeof said === "string" ? utf8.encode(said) : said;
      } catch (error) {
        throw failure(error);
      }
    },
    catalog: () => {
      checkVersions();
      return [...cards, ...known, ...limitCards()].map((card) => card.said());
    },
  };
}
