// What a web or Node app expects to find that its engine lacks, small enough
// for every app to carry. It runs before any module of the app.

URL.canParse ??= (url, base) => {
  try {
    return new URL(url, base) !== undefined;
  } catch {
    return false;
  }
};

// No event of another kind comes between: a call waits on nothing outside.
globalThis.setImmediate ??= (run, ...args) => {
  queueMicrotask(() => run(...args));
};

// What asks the host while the app is built, where there is none to ask: it
// would stop the build with a trap that names nothing. `performance.now()`
// stands at 0, as it stands still in a call, and `Math.random()` draws from
// a sequence of its own, so that a page can be drawn to warm the app. The
// rest throw, and so do reads and writes of the app's data (src/db.ts): a secret made there would be the same in every call after.
let drawn = 1;
const refused = (name) => () => {
  throw new Error(`${name} asks the host, and there is none while the app is built: use it in a call`);
};
const building = [
  [performance, "now", () => 0],
  // Park and Miller's generator.
  [Math, "random", () => (drawn = (drawn * 48271) % 2147483647) / 2147483647],
  [crypto, "getRandomValues", refused("crypto.getRandomValues")],
  [crypto, "randomUUID", refused("crypto.randomUUID")],
  [globalThis, "setTimeout", refused("setTimeout")],
  [globalThis, "setInterval", refused("setInterval")],
].map(([holder, name, stand]) => {
  const own = holder[name];
  holder[name] = stand;
  return () => {
    holder[name] = own;
  };
});

/** What ends the build, as the first call begins: src/build.ts adds to it, and runs it. */
globalThis[Symbol.for("oleaph.building")] = building;
