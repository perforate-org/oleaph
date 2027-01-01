// What a web or Node app expects to find that its engine lacks, small enough
// for every app to carry. It runs before any module of the app.

import { print } from "oleaph:db/log@0.1.0";
import { getInsecureRandomU64 } from "wasi:random/insecure@0.2.6";

import { worded } from "./worded.mjs";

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

// The engine's `stack` names the places alone, as `draw@app.js:1:2`. What is
// written for V8 prints it as all there is to know of an error, so it begins
// with what the error says, and names the places as V8 does.
const stack = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
if (stack?.get) {
  Object.defineProperty(Error.prototype, "stack", {
    ...stack,
    get() {
      const places = Reflect.apply(stack.get, this, []);
      if (typeof places !== "string") return places;
      const named = places.trimEnd().split("\n").filter(Boolean).map((place) => {
        const at = place.lastIndexOf("@");
        return at > 0 ? `    at ${place.slice(0, at)} (${place.slice(at + 1)})` : `    at ${place.slice(at + 1)}`;
      });
      return [Error.prototype.toString.call(this), ...named].join("\n");
    },
  });
}

// What the console says of a call is logged at the level it was said at. While
// the app is built it goes to whoever builds it.
const levels = { debug: "debug", error: "error", info: "info", log: "info", trace: "debug", warn: "warn" };
let logs = false;
for (const [name, level] of Object.entries(levels)) {
  const write = console[name];
  console[name] = (...said) => {
    const text = worded(name === "trace" ? [...said, new Error("trace").stack] : said);
    if (logs) print(level, text);
    else Reflect.apply(write, console, [text]);
  };
}

// The engine's own draws what `crypto` does, which a call may have to wait
// for. `Math.random()` promises no secret, so it need not.
Math.random = () => Number(getInsecureRandomU64() >> 11n) / 2 ** 53;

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
building.push(() => {
  logs = true;
});
