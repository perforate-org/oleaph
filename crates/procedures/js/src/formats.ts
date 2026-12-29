/**
 * How the values of an app's maps are kept, when the app changed their
 * format as it ran:
 *
 * ```ts
 * const users = defineMap("users", t.text, t.json<User>());
 *
 * defineData({
 *   migrations: {
 *     2: change(users, {
 *       up: ({ first, last }: UserV1): User => ({ name: `${first} ${last}` }),
 *       down: ({ name }: User): UserV1 => ({ first: name, last: "" }),
 *     }),
 *   },
 * });
 * ```
 *
 * The app reads and writes the new format alone. A value that is still in the
 * one from before goes through `up` as it is read. While the version of the
 * app from before may run, new values go through `down` as they are written,
 * so that it can read them.
 *
 * In the app's area each value says which format it is in, by the number of
 * the change that made it: see `oleaph-data`'s `Format`.
 */

import { DecodeError, mark, split, type TypedMap, type ValueLayout, type ValueType } from "@oleaph/data";

/** The format from before every change. */
export const FIRST = 1;

/** How a change makes a value of the format from before a new one. */
export type Changes<Before, After> = {
  /** Makes a new value of an old one. */
  up: (before: Before) => After;
  /**
   * Makes the old value of a new one. Without it, the version of the app from
   * before cannot run once this one does.
   */
  down?: (after: After) => Before;
  /** The type the old values were kept as: that of the map, unless given. */
  from?: ValueType<Before>;
};

/** What keeps values that may change: a map, or a cell. */
export type Changing<K, V> = TypedMap<K, V> | { readonly held: TypedMap<true, V> };

/** A change of the values of a map, and the format that it made. */
export type Step = {
  readonly format: number;
  readonly layout: ValueLayout<unknown>;
  /** What became of the values: the same ones, or, where nothing from before is left, no one knows. */
  readonly how: Changes<unknown, unknown> | "same" | "settled";
};

/** The changes of each map that has any, by its name, the first one first. */
const changed = new Map<string, Changed<unknown>>();

function nameOf<K, V>(map: TypedMap<K, V>): string {
  return String.fromCharCode(...map.name);
}

/** Keeps the values of `map` in the formats that `steps` made, the first one first. */
export function stepsOf(map: TypedMap<never, unknown>, steps: Step[]): void {
  changed.set(nameOf(map), new Changed(steps));
}

/** The values of a map that changed. */
class Changed<V> {
  readonly #steps: Step[];

  constructor(steps: Step[]) {
    this.#steps = steps;
  }

  /** How the values lie that the step `at` made, or none for -1. */
  #layout(at: number): ValueLayout<unknown> {
    // The change after knows what it changes; the newest are of the map's type.
    const next = this.#steps.slice(at + 1).find(({ how }) => how !== "same")?.how;
    const from = typeof next === "object" ? next.from : undefined;
    return from?.value ?? (this.#steps.at(-1) as Step).layout;
  }

  /** Which step made what is written as the app writes `format`: -1 for none. */
  #at(format: number): number {
    return this.#steps.findLastIndex((step) => step.format <= format);
  }

  fromBytes(kept: Uint8Array): V {
    const [format, bytes] = split(kept);
    const at = this.#at(format);
    const steps = this.#steps.slice(at + 1);
    if (format !== (this.#steps[at]?.format ?? FIRST) || steps.some(({ how }) => how === "settled")) {
      throw new DecodeError(`the map does not know format ${format}`);
    }
    const newer = (value: unknown, { how }: Step) => (typeof how === "object" ? how.up(value) : value);
    return steps.reduce(newer, this.#layout(at).fromBytes(bytes)) as V;
  }

  /** The bytes that keep `value` while the app writes `writing`. */
  toBytes(value: V, writing: number): Uint8Array {
    const at = this.#at(writing);
    const older = this.#steps.slice(at + 1).reduceRight((value: unknown, { how }) => {
      if (how === "same") {
        return value;
      }
      if (how === "settled" || how.down === undefined) {
        throw new Error(`a change since format ${writing} has no way back`);
      }
      return how.down(value);
    }, value);
    return mark(this.#steps[at]?.format ?? FIRST, this.#layout(at).toBytes(older));
  }
}

/** Whether a change made the values of `map` what they are. */
export function isChanged<K, V>(map: TypedMap<K, V>): boolean {
  return changed.size > 0 && changed.has(nameOf(map));
}

/**
 * How the app's area keeps the values of `map`, while the app writes the format
 * that `writing` tells.
 */
export function keptOf<K, V>(map: TypedMap<K, V>, writing: () => number): ValueLayout<V> {
  if (map.name.length === 0) {
    // Every key there is, or pages: a value is all of its bytes.
    return map.value;
  }
  const values = changed.size > 0 ? (changed.get(nameOf(map)) as Changed<V> | undefined) : undefined;
  if (values !== undefined) {
    return { toBytes: (value) => values.toBytes(value, writing()), fromBytes: (kept) => values.fromBytes(kept) };
  }
  return {
    toBytes: (value) => mark(FIRST, map.value.toBytes(value)),
    fromBytes(kept) {
      const [format, bytes] = split(kept);
      if (format !== FIRST) {
        throw new DecodeError(`the map does not know format ${format}`);
      }
      return map.value.fromBytes(bytes);
    },
  };
}
