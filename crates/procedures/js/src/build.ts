/**
 * The build of an app, in which no host is there to ask: node/globals.mjs
 * says that it goes on, and holds what ends it. On Node, where the tests
 * run, nothing does.
 */

const held = () => (globalThis as unknown as Record<symbol, (() => void)[] | undefined>)[Symbol.for("oleaph.building")];

/** Whether the app is being built still. */
export const building = (): boolean => (held()?.length ?? 0) > 0;

/** Says that a call began. */
export function begin(): void {
  for (const end of held()?.splice(0) ?? []) end();
}

/**
 * The host's functions `imports`, which throw while the app is built:
 * asking the host there would stop the build, and name nothing.
 */
export function hosted<T extends object>(imports: T): T {
  if (!building()) return imports;
  const names = Object.keys(imports) as (keyof T)[];
  const refused = (name: keyof T) => () => {
    throw new Error(`${String(name)} asks for the app's data, and there is none while the app is built: ask in a call`);
  };
  const given = Object.fromEntries(names.map((name) => [name, refused(name)])) as T;
  held()?.push(() => Object.assign(given, imports));
  return given;
}
