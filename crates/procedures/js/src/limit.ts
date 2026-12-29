/** Limits: how often something may be done. */

import { type KeyType, t, type TypedMap } from "@oleaph/data";
import { Standard } from "@oleaph/data/wire";
import * as db from "./db.ts";
import { type Of, Scope, type ScopeKey } from "./scope.ts";

/** How often a {@link Limit} lets something through. */
export interface Rate {
  /** How many it lets through within any stretch of time as long as `per`. */
  readonly times: number;
  /** In milliseconds. */
  readonly per: number;
}

/**
 * Whether a {@link Limit} let something through, and how many more it would
 * now; or how many milliseconds until it would, if nothing else is taken until
 * then.
 */
export type Taken =
  | { readonly ok: true; readonly left: number }
  | { readonly ok: false; readonly retryAfter: number };

/** Takes of about the same moment: when the last of them was, by which all of them go. */
interface Take {
  at: number;
  count: number;
}

/**
 * So many takes that a limit remembers each by itself. One that lets more
 * through keeps them in as many parts of its period.
 */
const PARTS = 64;

/** The bytes that a {@link Take} is kept in: `at: u64 | count: u32`. */
const TAKE = 12;

const MOST = 0xffff_ffff;

/** How often something may be done: what {@link defineLimit} defines. */
export class Limit implements Of<Limit> {
  readonly #scope: Scope;
  readonly #rate: Rate;
  readonly #held: TypedMap<true, Uint8Array>;

  constructor(scope: Scope, { times, per }: Rate) {
    whole("times", times, 1, MOST);
    whole("per", per, 1, Number.MAX_SAFE_INTEGER);
    this.#scope = scope;
    this.#rate = { times, per };
    this.#held = scope.holding(Standard.limit, t.empty, t.bytes);
  }

  of(...key: [ScopeKey, ...ScopeKey[]]): Limit {
    return new Limit(this.#scope.of(...key), this.#rate);
  }

  inPlot<P>(type: KeyType<P>, plot: P): Limit {
    return new Limit(this.#scope.inPlot(type, plot), this.#rate);
  }

  /** Its key. */
  get prefix(): Uint8Array {
    return this.#held.prefix;
  }

  /**
   * Takes one, or `count` at once, if the limit lets all of them. It throws a
   * `RangeError` where `count` is more than it ever lets through.
   */
  take(count = 1): Taken {
    const { times, per } = this.#rate;
    whole("count", count, 1, times);
    const [now, takes] = [Number(db.now()), this.#takes()];
    const left = times - counted(takes) - count;
    if (left < 0) {
      return { ok: false, retryAfter: until(takes, times - count) + per - now };
    }
    const part = times <= PARTS ? 1 : Math.ceil(per / PARTS);
    const last = takes.at(-1);
    if (last !== undefined && Math.floor(last.at / part) === Math.floor(now / part)) {
      last.at = now;
      last.count += count;
    } else {
      takes.push({ at: now, count });
    }
    db.put(this.#held, true, encoded(takes), { expiresIn: per });
    return { ok: true, left };
  }

  /** How many it would let through now. */
  get left(): number {
    return Math.max(this.#rate.times - counted(this.#takes()), 0);
  }

  /**
   * Forgets what was taken, so that it lets all of its times through again:
   * after the right password, say.
   */
  clear(): void {
    db.delete(this.#held, true);
  }

  /** The takes that still count, the oldest first. */
  #takes(): Take[] {
    const now = Number(db.now());
    return decoded(db.get(this.#held, true)).filter(({ at }) => now - at < this.#rate.per);
  }
}

function whole(name: string, value: number, least: number, most: number): void {
  if (!Number.isInteger(value) || value < least || value > most) {
    throw new RangeError(`${name} is ${value}, and not an integer from ${least} to ${most}`);
  }
}

const counted = (takes: Take[]) => takes.reduce((sum, { count }) => sum + count, 0);

/** The moment of the take that has to go for no more than `most` to count. */
function until(takes: Take[], most: number): number {
  let count = counted(takes);
  return takes.find((take) => (count -= take.count) <= most)?.at ?? 0;
}

function decoded(bytes: Uint8Array = new Uint8Array()): Take[] {
  const held = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  return Array.from({ length: Math.floor(bytes.length / TAKE) }, (_, take) => ({
    at: Number(held.getBigUint64(take * TAKE, true)),
    count: held.getUint32(take * TAKE + 8, true),
  }));
}

function encoded(takes: Take[]): Uint8Array {
  const bytes = new Uint8Array(takes.length * TAKE);
  const held = new DataView(bytes.buffer);
  takes.forEach(({ at, count }, take) => {
    held.setBigUint64(take * TAKE, BigInt(at), true);
    held.setUint32(take * TAKE + 8, count, true);
  });
  return bytes;
}

/**
 * The limit named `name`: how often something may be done, `times` within any
 * stretch of time as long as `per` milliseconds.
 *
 * ```ts
 * const comments = defineLimit("comments", { times: 20, per: 10_000 });
 *
 * const taken = comments.of(user).take();
 * if (!taken.ok) return tooMany(taken.retryAfter);
 * ```
 *
 * It is kept with the app's data, so it holds for all nodes together, and a
 * call that fails has taken nothing. For that each take is a write, so a `GET`
 * cannot take. One that is turned away writes nothing.
 *
 * It never lets more through than it says. One of up to 64 times lets through
 * again at the very moment that a take is `per` old, and one of more may be
 * late by up to a 64th of `per`.
 *
 * Both numbers may change from one version of the app to the next: what was
 * taken before still counts, for as long as it was to when it was taken.
 */
export function defineLimit(name: string, rate: Rate): Limit {
  return new Limit(Scope.named(name), rate);
}
