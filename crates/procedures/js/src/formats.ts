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
import type { Scope } from "./scope.ts";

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

/** What keeps values a key at a time: a map, or a cell. */
export type Keyed<K, V> = TypedMap<K, V> | { readonly held: TypedMap<true, V> };

/** What keeps values in pages: a journal, a queue or a volume. */
export interface Paged<V> {
  /** @internal The map of its pages, which says what its values are. */
  readonly held: TypedMap<number, V>;
  /** @internal The one of the same kind over `scope`. */
  over(scope: Scope): Paged<V>;
  /**
   * @internal Has what `page` holds, or what lies beside the pages for none, be
   * in the format that an app keeps it in which writes the format `writing`.
   */
  rewrite(page: number | undefined, writing: number): void;
}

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

/** How the values of a map lie in each format that they may be in. */
export interface Formats<V> {
  /** The format of what is written as the app writes the one that `writing` tells. */
  at(writing: () => number): number;
  /** The changes of a value in `format` until now, the first one first. */
  since(format: number): readonly Step[];
  /** The value that `bytes` are in `format`. */
  read(format: number, bytes: Uint8Array): V;
  /** The bytes of `value` in `format`. */
  lay(value: V, format: number): Uint8Array;
}

/** The values of a map that changed. */
class Changed<V> implements Formats<V> {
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

  at(writing: () => number): number {
    return this.#steps[this.#at(writing())]?.format ?? FIRST;
  }

  since(format: number): readonly Step[] {
    const at = this.#at(format);
    const steps = this.#steps.slice(at + 1);
    if (format !== (this.#steps[at]?.format ?? FIRST) || steps.some(({ how }) => how === "settled")) {
      throw unknown(format);
    }
    return steps;
  }

  read(format: number, bytes: Uint8Array): V {
    const newer = (value: unknown, { how }: Step) => (typeof how === "object" ? how.up(value) : value);
    return this.since(format).reduce(newer, this.#layout(this.#at(format)).fromBytes(bytes)) as V;
  }

  lay(value: V, format: number): Uint8Array {
    const at = this.#at(format);
    const older = this.#steps.slice(at + 1).reduceRight((value: unknown, { how }) => {
      if (how === "same") {
        return value;
      }
      if (how === "settled" || how.down === undefined) {
        throw new Error(`a change since format ${format} has no way back`);
      }
      return how.down(value);
    }, value);
    return this.#layout(at).toBytes(older);
  }
}

/** The values of a map that never changed. */
class Unchanged<V> implements Formats<V> {
  readonly #layout: ValueLayout<V>;

  constructor(layout: ValueLayout<V>) {
    this.#layout = layout;
  }

  at(): number {
    return FIRST;
  }

  since(format: number): readonly Step[] {
    if (format !== FIRST) {
      throw unknown(format);
    }
    return [];
  }

  read(format: number, bytes: Uint8Array): V {
    this.since(format);
    return this.#layout.fromBytes(bytes);
  }

  lay(value: V): Uint8Array {
    return this.#layout.toBytes(value);
  }
}

const unknown = (format: number) => new DecodeError(`the map does not know format ${format}`);

/** Whether a change made the values of `map` what they are. */
export function isChanged<K, V>(map: TypedMap<K, V>): boolean {
  return changed.size > 0 && changed.has(nameOf(map));
}

/** The formats that the values of `map` may be in. */
export function formatsOf<K, V>(map: TypedMap<K, V>): Formats<V> {
  const known = changed.size > 0 ? (changed.get(nameOf(map)) as Changed<V> | undefined) : undefined;
  return known ?? new Unchanged(map.value);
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
  const formats = formatsOf(map);
  return {
    toBytes(value) {
      const format = formats.at(writing);
      return mark(format, formats.lay(value, format));
    },
    fromBytes: (kept) => formats.read(...split(kept)),
  };
}

/** The format that the app is to write, once it asked: each call has an instance of its own. */
let asked: number | undefined;

/** The format that the app is to write, which `ask` asks the host for: the newest for none. */
export function askedFor(ask: () => number | undefined): number {
  asked ??= ask() ?? Infinity;
  return asked;
}

/** Forgets what the host said, as for another call. */
export function forgetAsked(): void {
  asked = undefined;
}
