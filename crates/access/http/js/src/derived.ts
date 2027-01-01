/** The public half of a key at once, for a program that prints it. */

import type { Bytes } from "./bytes.ts";
import { publicOf } from "./seed.ts";

/**
 * The public half of the key that FIPS 204 derives from `seed`.
 *
 * It stands apart from `seed.ts`, which `key.ts` loads later: if this package named
 * what is in there, esbuild would load it at once for programs that do not call this.
 */
export function publicDerived(seed: Bytes): Bytes {
  return publicOf(seed);
}
