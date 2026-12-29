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

import { type JsonValue, type KeyType, split, type TypedMap } from "@oleaph/data";
import { locate } from "@oleaph/data/wire";

import { Failed } from "./call.ts";
import { Card } from "./cards.ts";
import { type Changes, type Changing, FIRST, keptOf, type Step, stepsOf } from "./formats.ts";
import { answering } from "./procedures.ts";
import { type Setup, setUpBy } from "./setup.ts";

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

/** One of an app's migrations: what {@link change}, {@link each}, {@link once} and {@link settled} make. */
export type Migration =
  | { readonly kind: "change"; readonly map: AnyMap; readonly how: Changes<unknown, unknown> }
  | { readonly kind: "each"; readonly map: AnyMap; readonly visit: Visit<unknown, unknown> }
  | { readonly kind: "once"; readonly run: () => void }
  | { readonly kind: "settled"; readonly map: AnyMap | undefined };

type AnyMap = TypedMap<never, unknown>;

/** The map that keeps the values of `changing`. */
function mapOf<K, V>(changing: Changing<K, V>): AnyMap {
  return ("held" in changing ? changing.held : changing) as AnyMap;
}

/**
 * Gives the values of `map` another format, or that of a cell.
 *
 * As every migration, it is of the map in every plot, and for every key that it
 * is split by with `of`.
 */
export function change<K, V, Before, After = V>(map: Changing<K, V>, how: Changes<Before, After>): Migration {
  return { kind: "change", map: mapOf(map), how: how as Changes<unknown, unknown> };
}

/**
 * Does `visit` for each value of `map` that is there and that no version of the
 * app wrote which knows this migration.
 *
 * It runs on the shard that keeps the value, and writes only what is kept there
 * too: keys of the same plot always are. Where it throws, the value stays as it
 * is, and the migration goes on once another version of the app is there.
 */
export function each<K, V>(map: Changing<K, V>, visit: Visit<K, V>): Migration {
  return { kind: "each", map: mapOf(map), visit: visit as Visit<unknown, unknown> };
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
 * and the number stays. It names the map, unless the app has that no more or
 * the migration was of none.
 */
export function settled<K, V>(map?: Changing<K, V>): Migration {
  return { kind: "settled", map: map === undefined ? undefined : mapOf(map) };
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

/** The migrations of one map, the first one first. */
type OfMap = { map: AnyMap; steps: Step[]; visits: { format: number; visit: Visit<unknown, unknown> }[] };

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
  if (setup !== undefined) {
    setUpBy(setup);
  }
  defined = true;
}

/** An app's migrations, by the map that each is of. */
class Migrations {
  readonly #maps = new Map<string, OfMap>();
  readonly #once = new Map<number, () => void>();
  /** The number up to which nothing is left of the migrations of no map. */
  #settled = FIRST;

  constructor(numbered: readonly (readonly [number, Migration])[]) {
    for (const [at, [format, migration]] of numbered.entries()) {
      if (format !== FIRST + 1 + at) {
        throw new Error(`defineData: there is no migration ${FIRST + 1 + at}: they are numbered from 2 on, and each stays`);
      }
      this.#add(format, migration);
    }
    for (const { map, steps } of this.#maps.values()) {
      stepsOf(map, steps);
    }
  }

  #add(format: number, migration: Migration): void {
    if (migration.kind === "once") {
      this.#once.set(format, migration.run);
      return;
    }
    if (migration.map === undefined) {
      this.#settled = format;
      return;
    }
    const { map, steps, visits } = this.#of(migration.map);
    const layout = map.value;
    switch (migration.kind) {
      case "change":
        steps.push({ format, layout, how: migration.how });
        break;
      case "each":
        steps.push({ format, layout, how: "same" });
        visits.push({ format, visit: migration.visit });
        break;
      case "settled":
        steps.push({ format, layout, how: "settled" });
    }
  }

  /** Those of `map` so far. */
  #of(map: AnyMap): OfMap {
    const name = nameOf(map);
    if (name === "") {
      throw new Error("defineData: the map of every key has no migrations");
    }
    const known = this.#maps.get(name) ?? { map: map.unsplit, steps: [], visits: [] };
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
      const [before] = split(kept);
      const values = keptOf(own.map, () => writing);
      const value = values.fromBytes(kept);
      const place: Place = { plot: (type) => (plot === undefined ? undefined : type.key.decode(plot)), of: parts };
      for (const { format, visit } of own.visits) {
        if (before < format && format <= writing) {
          now(`migration ${format}`, () => visit(own.map.readKey(unsplit), value, place));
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
      const said = later.map(({ format, how }) => (typeof how === "object" && how.down === undefined ? `${format}!` : `${format}`));
      return ["map", hex(name), steps[last]?.format ?? FIRST, ...said].join(" ");
    });
    const once = [...this.#once.keys()].map((format) => `once ${format}`);
    return [...lines, ...once, `settled ${this.#settled}`, ""].join("\n");
  }
}
