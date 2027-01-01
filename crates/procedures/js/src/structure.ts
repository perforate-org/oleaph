/** Structures an app makes of maps, sets and cells. */

import type { KeyType } from "@oleaph/data";
import { makes } from "./results.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";
import { note, stepsOf, type Versions } from "./versions.ts";

/** A type of structure: called with a name, it gives the one of that name. */
export interface Defined<T> {
  (name: string): T & Of<T>;
  /** The one over `scope`: for a structure that is a part of another. */
  over(scope: Scope): T;
}

/**
 * The type of structure that `make` makes in the scope it is given, which is
 * its own:
 *
 * ```ts
 * const ranking = defineType("ranking", (scope) => {
 *   const scores = scope.map("scores", t.text, t.u64);
 *   const order = scope.map("order", t.tuple(t.u64, t.text), t.empty);
 *   return {
 *     set(name: string, score: bigint) {
 *       const old = db.put(scores, name, score);
 *       if (old !== undefined) db.delete(order, [old, name]);
 *       db.put(order, [score, name], true);
 *     },
 *     top: (limit: number) => db.range(order, { reverse: true, limit }).map(([[, name]]) => name),
 *   };
 * });
 *
 * const game = ranking("game");
 * game.of(room).set("ann", 10n); // the ranking of one room
 * ```
 *
 * A read that costs much and changes seldom can go through `scope.cache`, which
 * keeps what it returns as `defineCache` does: `top: scope.cache("top", type, read)`.
 *
 * Structures of different kinds share no key, whatever their names: change
 * `kind` when the parts come to mean something else.
 *
 * When the parts change, `versions` says how, in numbers of the type's own. An
 * app that keeps data of the type says with `upgrade` which of its migrations
 * brings it there:
 *
 * ```ts
 * const ranking = defineType("ranking", make, {
 *   2: (scope) => change(scope.map("scores", t.text, t.u64), { up: (old) => old * 10n, down: (now) => now / 10n }),
 * });
 * const game = ranking("game");
 *
 * defineData({ migrations: { 2: upgrade(game, 2) } });
 * ```
 */
export function defineType<T extends object>(
  kind: string,
  make: (scope: Scope) => T,
  versions: Versions = {},
): Defined<T> {
  const steps = stepsOf(kind, versions);
  const made = (scope: Scope, label: string): T => {
    const own = scope.ofKind(kind);
    const structure = make(own);
    if (steps.length > 0) {
      note(structure, { label, scope: own, steps });
    }
    return structure;
  };
  const over = (scope: Scope): T => made(scope, `the ${kind} within another type`);
  makes(kind, (...place) => {
    const scope = Scope.ofMade(kind, ...place);
    make(scope);
    return scope.making;
  });
  const named = (name: string): T & Of<T> => {
    const scope = Scope.named(name);
    const one = (scope: Scope) => made(scope, `${kind}("${name}")`);
    return Object.assign(one(scope), {
      of: (...key: [ScopeKey, ...ScopeKey[]]) => one(scope.of(...key)),
      inPlot: <P>(type: KeyType<P>, plot: P) => one(scope.inPlot(type, plot)),
    });
  };
  return Object.assign(named, { over });
}
