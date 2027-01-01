/** Structures an app makes of maps, sets and cells. */

import type { KeyType } from "@oleaph/data";
import { makes } from "./results.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";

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
 */
export function defineType<T extends object>(kind: string, make: (scope: Scope) => T): Defined<T> {
  const over = (scope: Scope): T => make(scope.ofKind(kind));
  makes(kind, (...place) => {
    const scope = Scope.ofMade(kind, ...place);
    make(scope);
    return scope.making;
  });
  const named = (name: string): T & Of<T> => {
    const scope = Scope.named(name);
    return Object.assign(over(scope), {
      of: (...key: [ScopeKey, ...ScopeKey[]]) => over(scope.of(...key)),
      inPlot: <P>(type: KeyType<P>, plot: P) => over(scope.inPlot(type, plot)),
    });
  };
  return Object.assign(named, { over });
}
