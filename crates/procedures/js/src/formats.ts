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

import { DecodeError, type JsonValue, mark, split, type TypedMap, type ValueLayout, type ValueType } from "@oleaph/data";

import { type Setup, setUpBy } from "./setup.ts";

/** The format from before every change. */
const FIRST = 1;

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

/** One of an app's migrations: a change of the values of a map. */
export class Change {
  readonly name: string;
  readonly map: TypedMap<never, unknown>;
  readonly how: Changes<unknown, unknown> | undefined;

  constructor(changing: Changing<never, unknown>, how: Changes<unknown, unknown> | undefined) {
    const map = "held" in changing ? changing.held : changing;
    this.name = nameOf(map);
    this.map = map as TypedMap<never, unknown>;
    this.how = how;
  }
}

/**
 * Gives the values of `map` another format, or that of a cell. In every plot,
 * and for every key that it is split by with `of`, it is the same.
 */
export function change<K, V, Before, After = V>(map: Changing<K, V>, how: Changes<Before, After>): Change {
  return new Change(map as Changing<never, unknown>, how as Changes<unknown, unknown>);
}

/**
 * What is left of a {@link change} of `map` once no value from before it is:
 * how to read those can go, and the number stays.
 */
export function settled<K, V>(map: Changing<K, V>): Change {
  return new Change(map as Changing<never, unknown>, undefined);
}

/** What an app says of its data. */
export type Data<Config = JsonValue | undefined> = {
  /**
   * Runs once, as the app is installed in a space for the first time and
   * before it takes a call: writes the values that it starts with, say.
   */
  setup?: Setup<Config>;
  /** The changes of its format, numbered from 2 on without a gap. */
  migrations?: Readonly<Record<number, Change>>;
};

/** A change, and the format that it made. */
type Numbered = { format: number; layout: ValueLayout<unknown>; how: Changes<unknown, unknown> | undefined };

/** The changes of each map that has any, by its name, the first one first. */
const changed = new Map<string, Changed<unknown>>();

/** Whether the app said what its data is. */
let defined = false;

function nameOf<K, V>(map: TypedMap<K, V>): string {
  return String.fromCharCode(...map.name);
}

/**
 * Says what the app's data is. Do so once, while the app loads, where every
 * call finds it.
 */
export function defineData<Config = JsonValue | undefined>({ setup, migrations = {} }: Data<Config>): void {
  if (defined) {
    throw new Error("defineData: the app's data is defined already");
  }
  const each = Object.entries(migrations).map(([number, change]) => [Number(number), change] as const);
  const byMap = new Map<string, Numbered[]>();
  for (const [at, [format, { name, map, how }]] of each.sort(([left], [right]) => left - right).entries()) {
    if (format !== FIRST + 1 + at) {
      throw new Error(`defineData: there is no migration ${FIRST + 1 + at}: they are numbered from 2 on, and each stays`);
    }
    if (name === "") {
      throw new Error("defineData: the map of every key has no format to change");
    }
    const steps = byMap.get(name) ?? [];
    steps.push({ format, layout: map.value, how });
    byMap.set(name, steps);
  }
  for (const [name, steps] of byMap) {
    changed.set(name, new Changed(steps));
  }
  if (setup !== undefined) {
    setUpBy(setup);
  }
  defined = true;
}

/** The values of a map that changed. */
class Changed<V> {
  readonly #steps: Numbered[];

  constructor(steps: Numbered[]) {
    this.#steps = steps;
  }

  /** How the values lie that the step `at` made, or none for -1. */
  #layout(at: number): ValueLayout<unknown> {
    // The step after knows what it changes; the newest are of the map's type.
    const from = this.#steps[at + 1]?.how?.from;
    return from?.value ?? (this.#steps.at(-1) as Numbered).layout;
  }

  /** Which step made what is written as the app writes `format`: -1 for none. */
  #at(format: number): number {
    return this.#steps.findLastIndex((step) => step.format <= format);
  }

  fromBytes(kept: Uint8Array): V {
    const [format, bytes] = split(kept);
    const at = this.#at(format);
    const steps = this.#steps.slice(at + 1);
    if (format !== (this.#steps[at]?.format ?? FIRST) || steps.some(({ how }) => how === undefined)) {
      throw new DecodeError(`the map does not know format ${format}`);
    }
    const value = steps.reduce((value, { how }) => how?.up(value), this.#layout(at).fromBytes(bytes));
    return value as V;
  }

  /** The bytes that keep `value` while the app writes `writing`. */
  toBytes(value: V, writing: number): Uint8Array {
    const at = this.#at(writing);
    const older = this.#steps.slice(at + 1).reduceRight((value: unknown, { how }) => {
      if (how?.down === undefined) {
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
