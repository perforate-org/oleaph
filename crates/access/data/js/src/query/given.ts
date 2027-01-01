/**
 * `Temporal` and {@link ZonedTime} for the programs that name them, which may
 * make values before anything was loaded: so the polyfill comes with the names,
 * and a bundler drops both together.
 */

import { Temporal as Given } from "temporal-polyfill";

import { holdTemporal } from "./engine.ts";
import { ZonedTime as Zoned } from "./zoned-time.ts";

function held<T>(name: T): T {
  holdTemporal(Given);
  return name;
}

export const ZonedTime = /* @__PURE__ */ held(Zoned);
export type ZonedTime = Zoned;
export { Temporal } from "temporal-polyfill";
