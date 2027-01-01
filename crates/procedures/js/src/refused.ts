/// <reference path="./host.d.ts" />

/** What the host refuses, as an app catches it. */

import type { Fault } from "oleaph:db/objects@0.1.0";
import type { Refusal as Unsearched } from "oleaph:db/search@0.1.0";
import type { Fault as Ungiven } from "oleaph:db/words@0.1.0";

/** Why the host refused a read or a write. */
export type Refusal =
  | "undeclared"
  | "read-only"
  | "not-an-integer"
  | "overflow"
  | "misnamed"
  | "too-large"
  | Fault
  | Unsearched
  | Ungiven;

/** A read or a write the host refused. */
export class Refused extends Error {
  readonly refusal: Refusal;

  constructor(refusal: Refusal) {
    super(`refused: ${refusal}`);
    this.name = "Refused";
    this.refusal = refusal;
  }
}

/** The host's refusal `error` carries, thrown as a `Refused`. */
function refused(error: unknown): never {
  const payload =
    typeof error === "object" && error !== null && "payload" in error ? error.payload : error;
  if (typeof payload === "string") {
    throw new Refused(payload as Refusal);
  }
  throw error;
}

/** What `ask` answers, a refusal of the host's thrown as a `Refused`. */
export function asking<T>(ask: () => T): T {
  try {
    return ask();
  } catch (error) {
    return refused(error);
  }
}
