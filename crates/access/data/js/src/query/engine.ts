/**
 * `Temporal`: JavaScript's own, or a polyfill where the engine has none yet, as
 * Node before 26 and Safari.
 *
 * The polyfill is larger than all else that a page needs of a client, so it is
 * loaded only where it is missed. What builds an app gives its engine one.
 */

import type { Temporal as Polyfill } from "temporal-polyfill";

type Engine = typeof Polyfill;

declare const Temporal: Engine | undefined;

/** The polyfill, once it was loaded. */
let loaded: Engine | undefined;

/** The engine's own, if it has one. */
const own = (): Engine | undefined => (typeof Temporal === "undefined" ? undefined : Temporal);

/** Goes by `polyfill` where the engine has no `Temporal`. */
export function holdTemporal(polyfill: Engine): void {
  loaded = polyfill;
}

/** Loads the polyfill where the engine has no `Temporal`. */
export async function loadTemporal(): Promise<void> {
  if (own() === undefined && loaded === undefined) {
    // Not the module that `given.ts` names: esbuild would load it at once with that.
    // Not the module that `given.ts` names: esbuild would load it at once with that.
    holdTemporal((await import("temporal-polyfill/implementation")).Temporal);
  }
}

/** The `Temporal` that values are made of. */
export function temporal(): Engine {
  const engine = own() ?? loaded;
  if (engine === undefined) {
    throw new TypeError("this engine has no Temporal, and its polyfill is not loaded yet");
  }
  return engine;
}
