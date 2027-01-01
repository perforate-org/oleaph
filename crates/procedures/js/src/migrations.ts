/**
 * What an app says of its data: how it sets itself up, and how it changes what
 * it keeps.
 *
 * ```ts
 * defineData({
 *   setup: () => db.put(stock, "tea", 100n),
 *   migrations: {
 *     2: change(users, { up: ({ first, last }: UserV1): User => ({ name: `${first} ${last}` }) }),
 *     3: each(orders, (id, order) => db.put(byBuyer, [order.buyer, id], 1n)),
 *     4: once(() => db.put(stock, "coffee", 100n)),
 *   },
 * });
 * ```
 *
 * The database makes the changes while the app runs, a few values at a time and
 * on each shard for itself, once the version that knows them runs for
 * everyone. It calls the procedures here for that, as it does a Rust app's: see
 * `oleaph_procedure::Migrations`.
 */

import { type JsonValue, type KeyType, split, t, type TypedMap } from "@oleaph/data";
import { locate, pathIn } from "@oleaph/data/wire";

import { Failed } from "./call.ts";
import { Card } from "./cards.ts";
import { type Changes, FIRST, type Keyed, keptOf, type Paged, type Step, stepsOf } from "./formats.ts";
import { answering } from "./procedures.ts";
import { Scope } from "./scope.ts";
import { type Setup, setUpBy } from "./setup.ts";
import { checkVersions, reach, versionedOf, type Versioned } from "./versions.ts";
import type { Volume } from "./volume.ts";

/** The procedure that the database calls to rewrite values: no one else may. */
const REWRITE = "oleaph:migrate";

/** The same for what runs once, whose number is its argument. */
const ONCE = "oleaph:once";

/** The card whose description is the formats of the app's data: see `oleaph-data`'s `Formats`. */
const FORMATS = "oleaph:migrations";

/** Where a value lies that a change does something with. */
export type Place = {
  /**
   * The plot that it lies in, which is of `type`, or `undefined` if it lies in
   * none: what is written there (`map.inPlot`) is on the same shard.
   */
  plot<P>(type: KeyType<P>): P | undefined;
  /**
   * The keys that its map is split by with `of`, in order: for a map of each
   * room, which room's it is. An integer is a `bigint`.
   */
  readonly of: readonly (string | bigint | Uint8Array)[];
};

/** Does something with the value under a key. */
export type Visit<K, V> = (key: K, value: V, place: Place) => void;

/**
 * One of an app's migrations: what {@link change}, {@link each}, {@link once}, {@link settled} and
 * {@link upgrade} make.
 */
export type Migration =
  | { readonly kind: "change"; readonly of: Part; readonly how: Changes<unknown, unknown> }
  | { readonly kind: "each"; readonly of: Part; readonly visit: Visit<unknown, unknown> }
  | { readonly kind: "once"; readonly run: () => void }
  | { readonly kind: "settled"; readonly of: Part | undefined }
  | { readonly kind: "upgrade"; readonly of: Versioned; readonly version: number };

type AnyMap = TypedMap<never, unknown>;

/** What a migration is of: a map, and the structure whose pages it says the values of, if it is that of one. */
type Part = { readonly map: AnyMap; readonly paged?: Paged<unknown> };

function partOf<K, V>(data: Keyed<K, V> | Paged<V>): Part {
  if ("over" in data) {
    return { map: data.held as AnyMap, paged: data as Paged<unknown> };
  }
  return { map: ("held" in data ? data.held : data) as AnyMap };
}

/**
 * Gives the bytes of `volume` another layout: `up` makes the new ones of the old
 * ones, in place. There is no way back.
 *
 * ```ts
 * // A count, of 4 bytes and since this change of 8.
 * change(count, {
 *   up(volume) {
 *     const before = new DataView(volume.read(0, 4).buffer).getUint32(0);
 *     const after = new DataView(new ArrayBuffer(8));
 *     after.setBigUint64(0, BigInt(before));
 *     volume.write(0, new Uint8Array(after.buffer));
 *   },
 * });
 * ```
 *
 * `up` works in memory, and what it did is written once all of it is done. So the
 * volume is to end within its first 16 MiB: a larger one is for the app to change,
 * some of it at a time.
 */
export function change(volume: Volume, how: { up: (volume: Volume) => void }): Migration;
/**
 * Gives the values of `data` another format: of a map, a cell, a journal or a
 * queue.
 *
 * As every migration, it is of the data in every plot, and for every key that it
 * is split by with `of`.
 */
export function change<K, V, Before, After = V>(data: Keyed<K, V> | Paged<V>, how: Changes<Before, After>): Migration;
export function change(data: Keyed<unknown, unknown> | Paged<unknown>, how: unknown): Migration {
  return { kind: "change", of: partOf(data), how: how as Changes<unknown, unknown> };
}

/**
 * Does `visit` for each value of `map` that is there and that no version of the
 * app wrote which knows this migration.
 *
 * It runs on the shard that keeps the value, and writes only what is kept there
 * too: keys of the same plot always are. Where it throws, the value stays as it
 * is, and the migration goes on once another version of the app is there.
 */
export function each<K, V>(map: Keyed<K, V>, visit: Visit<K, V>): Migration {
  return { kind: "each", of: partOf(map), visit: visit as Visit<unknown, unknown> };
}

/**
 * Does `run` once for the space, on the shard that keeps the first of the app's
 * keys, and before what a later migration does there.
 */
export function once(run: () => void): Migration {
  return { kind: "once", run };
}

/**
 * What is left of a migration once nothing from before it is: its code can go,
 * and the number stays. It names the data, unless the app has that no more or
 * the migration was of none.
 */
export function settled<K, V>(data?: Keyed<K, V> | Paged<V>): Migration {
  return { kind: "settled", of: data === undefined ? undefined : partOf(data) };
}

/**
 * Brings `structure`, which is of a type that `defineType` defined, to a version of
 * that type: with what the type says of each version since the one that it was
 * brought to before.
 *
 * As every migration, it is of the data in every plot, and for every key that it
 * is split by with `of`. For a structure within another type, that type says it, of
 * what its `over` made.
 */
export function upgrade(structure: object, version: number): Migration {
  return { kind: "upgrade", of: versionedOf(structure), version };
}

/** What an app says of its data. */
export type Data<Config = JsonValue | undefined> = {
  /**
   * Runs once, as the app is installed in a space for the first time and
   * before it takes a call: writes the values that it starts with, say.
   */
  setup?: Setup<Config>;
  /** What changed in it, numbered from 2 on without a gap. */
  migrations?: Readonly<Record<number, Migration>>;
};

/** What the migrations ask of the host. */
export type Host = {
  /** The format that the app is to write. */
  writing(): number;
  /** Keeps `value` under `key` of the app's area, as it is. */
  put(key: Uint8Array, value: Uint8Array): void;
};

/** What a migration does with the value at a key, which lies there. */
type Visits = { readonly format: number; readonly at: (key: Uint8Array) => Visit<unknown, unknown> };

/** The migrations of one map, the first one first. */
type OfMap = Part & { steps: Step[]; visits: Visits[] };

/** Whether the app said what its data is. */
let defined = false;

function nameOf(map: AnyMap): string {
  return String.fromCharCode(...map.name);
}

/** Runs `work`, which nothing waits for the promise of. */
function now(what: string, work: () => unknown): void {
  if (work() instanceof Promise) {
    throw new Failed(`the app's ${what} is async: nothing waits for what it has yet to do`);
  }
}

/** Says what the app's data is, once, and has `host` do what that asks for. */
export function define<Config>({ setup, migrations = {} }: Data<Config>, host: Host): void {
  if (defined) {
    throw new Error("defineData: the app's data is defined already");
  }
  const numbered = Object.entries(migrations).map(([number, migration]) => [Number(number), migration] as const);
  numbered.sort(([left], [right]) => left - right);
  if (numbered.length > 0) {
    new Migrations(numbered).answer(host);
  }
  checkVersions();
  if (setup !== undefined) {
    setUpBy(setup);
  }
  defined = true;
}

/** An app's migrations, by the map that each is of. */
class Migrations {
  readonly #maps = new Map<string, OfMap>();
  readonly #once = new Map<number, () => void>();
  /** The numbers of those that are of anything. */
  readonly #made = new Set<number>();
  /** The number up to which nothing is left of the migrations of no map. */
  #settled = FIRST;

  constructor(numbered: readonly (readonly [number, Migration])[]) {
    for (const [at, [format, migration]] of numbered.entries()) {
      if (format !== FIRST + 1 + at) {
        throw new Error(`defineData: there is no migration ${FIRST + 1 + at}: they are numbered from 2 on, and each stays`);
      }
      this.#add(format, migration);
      if (!this.#made.has(format)) {
        this.#settled = format;
      }
    }
    for (const { map, steps } of this.#maps.values()) {
      stepsOf(map, steps);
    }
  }

  /** Adds `migration`, and for one of a type how it is where the key given lies. */
  #add(format: number, migration: Migration, again?: (key: Uint8Array) => Migration): void {
    if (migration.kind === "once") {
      if (again !== undefined) {
        throw new Error("defineType: what runs once is for the app to say: a type may have many structures, or none");
      }
      this.#made.add(format);
      this.#once.set(format, migration.run);
      return;
    }
    if (migration.of === undefined) {
      return;
    }
    if (migration.kind === "upgrade") {
      this.#upgrade(format, migration.of, migration.version);
      return;
    }
    this.#made.add(format);
    const { map, steps, visits } = this.#of(migration.of);
    const layout = map.value;
    switch (migration.kind) {
      case "change":
        steps.push({ format, layout, how: migration.how });
        break;
      case "each":
        steps.push({ format, layout, how: "same" });
        visits.push({ format, at: (key) => ((again?.(key) ?? migration) as typeof migration).visit });
        break;
      case "settled":
        steps.push({ format, layout, how: "settled" });
    }
  }

  /** Adds what brings `versioned` to `version`. */
  #upgrade(format: number, versioned: Versioned, version: number): void {
    const { scope, steps } = versioned;
    for (const step of steps.slice(reach(versioned, version) - 1, version - 1)) {
      for (const [at, migration] of step(scope).entries()) {
        // What visits a value of one room is to write to what that room has.
        const again = (key: Uint8Array) => step(Scope.at(pathIn(key, scope.name), scope.name))[at] as Migration;
        this.#add(format, migration, again);
      }
    }
  }

  /** Those of `map` so far. */
  #of({ map, paged }: Part): OfMap {
    const name = nameOf(map);
    if (name === "") {
      throw new Error("defineData: the map of every key has no migrations");
    }
    const known = this.#maps.get(name) ?? { map: map.unsplit, steps: [], visits: [], ...(paged && { paged }) };
    this.#maps.set(name, known);
    return known;
  }

  /** Answers the database's calls of them, with `host`. */
  answer(host: Host): void {
    const answerer = (name: string, args: readonly Uint8Array[]) => {
      if (name === REWRITE) {
        this.#rewrite(args, host);
      } else if (name === ONCE) {
        this.#runOnce(new TextDecoder().decode(args[0]));
      } else {
        return undefined;
      }
      return "";
    };
    answering(answerer, Card.update(FORMATS, this.#said()));
  }

  #runOnce(number: string): void {
    const run = this.#once.get(Number(number));
    if (run === undefined) {
      throw new Failed(`no change ${number}`);
    }
    now(`migration ${number}`, run);
  }

  /**
   * Writes the values in `entries`, a key and its value by turns, in the format
   * that the app is to write, once the migrations up to that one did with each
   * what they do.
   */
  #rewrite(entries: readonly Uint8Array[], host: Host): void {
    const writing = host.writing();
    for (let at = 0; at + 1 < entries.length; at += 2) {
      const [key, kept] = entries.slice(at, at + 2) as [Uint8Array, Uint8Array];
      const { plot, parts, key: unsplit } = locate(key);
      const text = String.fromCharCode(...unsplit);
      const own = [...this.#maps].find(([name]) => text.startsWith(name))?.[1];
      if (own === undefined) {
        continue;
      }
      if (own.paged !== undefined) {
        const page = unsplit.subarray(own.map.prefix.length);
        const prefix = key.subarray(0, key.length - page.length);
        const paged = own.paged.over(Scope.at(prefix.subarray(0, -1), own.map.prefix.subarray(0, -1)));
        // What it held is to be read again: an earlier page that was given may have written in this one.
        paged.rewrite(page.length === 0 ? undefined : t.u32.key.decode(page), writing);
        continue;
      }
      const [before] = split(kept);
      const values = keptOf(own.map, () => writing);
      const value = values.fromBytes(kept);
      const place: Place = { plot: (type) => (plot === undefined ? undefined : type.key.decode(plot)), of: parts };
      for (const { format, at } of own.visits) {
        if (before < format && format <= writing) {
          now(`migration ${format}`, () => at(key)(own.map.readKey(unsplit), value, place));
        }
      }
      host.put(key, values.toBytes(value));
    }
  }

  /** The formats as the database reads them. */
  #said(): string {
    const hex = (name: string) => [...name].map((char) => char.charCodeAt(0).toString(16).padStart(2, "0")).join("");
    const maps = [...this.#maps].sort(([left], [right]) => (left < right ? -1 : 1));
    const lines = maps.map(([name, { steps }]) => {
      const last = steps.findLastIndex(({ how }) => how === "settled");
      const later = steps.slice(last + 1);
      const lost = new Set(later.filter(({ how }) => typeof how === "object" && how.down === undefined).map(({ format }) => format));
      // An upgrade by several versions may change a map more than once.
      const formats = [...new Set(later.map(({ format }) => format))];
      const said = formats.map((format) => `${format}${lost.has(format) ? "!" : ""}`);
      return ["map", hex(name), steps[last]?.format ?? FIRST, ...said].join(" ");
    });
    const once = [...this.#once.keys()].map((format) => `once ${format}`);
    return [...lines, ...once, `settled ${this.#settled}`, ""].join("\n");
  }
}
