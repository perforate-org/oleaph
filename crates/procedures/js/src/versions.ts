/**
 * The versions of the types that `defineType` defines, and which of them the data
 * of each structure is brought to.
 *
 * A type numbers its versions by itself, and an app its migrations. So the app
 * says with `upgrade` which of its migrations brings a structure of a type to
 * which version of that.
 */

import { beforeCalls } from "./build.ts";
import type { Migration } from "./migrations.ts";
import type { Scope } from "./scope.ts";

/**
 * What brings what a type keeps in `scope` to each of its versions from the one
 * before: numbered from 2 on without a gap, as an app's migrations are.
 */
export type Versions = Readonly<Record<number, (scope: Scope) => Migration | readonly Migration[]>>;

/** What brings the data in a scope to a version. */
type Step = (scope: Scope) => readonly Migration[];

/** A structure of a type that has versions. */
export type Versioned = {
  /** What an app's developer knows it as. */
  readonly label: string;
  /** Its own, in which its parts lie. */
  readonly scope: Scope;
  /** What brings it to each version, that to the version 2 first. */
  readonly steps: readonly Step[];
};

/** The structures that were made of types with versions. */
const made = new WeakMap<object, Versioned>();

/** The version that the app brings each structure to, by its name. */
const reached = new Map<string, number>();

/** Those made before the app said all of that, until it did. */
let waiting: Versioned[] | undefined = [];

const nameOf = ({ scope }: Versioned) => String.fromCharCode(...scope.name);

/** The steps that `versions` says of the type `kind`. */
export function stepsOf(kind: string, versions: Versions): Step[] {
  const numbers = Object.keys(versions).map(Number);
  numbers.sort((left, right) => left - right);
  return numbers.map((number, at) => {
    if (number !== at + 2) {
      throw new Error(`defineType: ${kind} has no version ${at + 2}: they are numbered from 2 on, and each stays`);
    }
    const step = versions[number] as Versions[number];
    return (scope) => [step(scope)].flat();
  });
}

/** Notes that `structure` is `versioned`, and fails if the app said that it is not brought to its version. */
export function note(structure: object, versioned: Versioned): void {
  made.set(structure, versioned);
  if (waiting === undefined) {
    check(versioned);
  } else {
    waiting.push(versioned);
  }
}

/** What `structure` is of the versions of its type. */
export function versionedOf(structure: object): Versioned {
  const versioned = made.get(structure);
  if (versioned === undefined) {
    throw new Error("upgrade: that is no structure of a type with versions: see defineType");
  }
  return versioned;
}

/** Fails unless each structure is brought to the version that its type is of, from now on too. */
export function checkVersions(): void {
  const made = waiting ?? [];
  waiting = undefined;
  made.forEach(check);
}

/** Says that `versioned` is brought to `version` now, and returns the one that it was brought to before. */
export function reach(versioned: Versioned, version: number): number {
  const name = nameOf(versioned);
  const before = reached.get(name) ?? 1;
  const last = versioned.steps.length + 1;
  if (!Number.isInteger(version) || version <= before || version > last) {
    throw new Error(`upgrade: ${versioned.label} goes from version ${before} up to ${last}, and not to ${version}`);
  }
  reached.set(name, version);
  return before;
}

// An app that says nothing of its data has no structure past the first version.
beforeCalls(checkVersions);

function check(versioned: Versioned): void {
  const last = versioned.steps.length + 1;
  if ((reached.get(nameOf(versioned)) ?? 1) < last) {
    throw new Error(
      `${versioned.label} is of version ${last} of its type: add upgrade(…, ${last}) to the migrations in defineData`,
    );
  }
}
