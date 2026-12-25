/**
 * Says that a call began, to node/globals.mjs, which stands in for the
 * host while an app is built. On Node, where the tests run, nothing does.
 */
export function begin(): void {
  const ended = (globalThis as unknown as Record<symbol, (() => void) | undefined>)[Symbol.for("oleaph.begin")];
  ended?.();
}
