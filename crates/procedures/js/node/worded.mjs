// How the console words what an app says: text as it is, and anything else as
// JSON, so that a line that is one object can be searched by what it holds
// (`oleaph logs <app> --where user.id=5`).

/** What JSON has no word for, of `value`, which `holder` holds under `key`. */
function plain(holder, key, value) {
  // A date or a URL had its `toJSON` called: `holder` has it as it was.
  const own = key === "" ? value : holder[key];
  switch (typeof own) {
    case "bigint":
    case "symbol":
      return String(own);
    case "function":
      return `[function ${own.name || "without a name"}]`;
    case "number":
      return Number.isFinite(own) ? own : String(own);
    default:
  }
  if (own instanceof Error) return own.stack;
  if (own instanceof Map) return [...own];
  if (own instanceof Set) return [...own];
  if (ArrayBuffer.isView(own) && !(own instanceof DataView)) return [...own];
  return value;
}

function json(value) {
  /** What holds what is being worded, from the outermost in. */
  const holders = [];
  return JSON.stringify(value, function word(key, said) {
    while (holders.length > 0 && holders.at(-1).made !== this) holders.pop();
    const made = plain(this, key, said);
    if (typeof made !== "object" || made === null) return made;
    const source = key === "" ? value : this[key];
    if (holders.some((holder) => holder.source === source)) return "[circular]";
    holders.push({ source, made });
    return made;
  });
}

/** `one` as text. */
function word(one) {
  if (typeof one === "string") return one;
  if (one instanceof Error) {
    return one.cause === undefined ? one.stack : `${one.stack}\ncaused by: ${word(one.cause)}`;
  }
  if (typeof one !== "object" || one === null) return typeof one === "function" ? plain({}, "", one) : String(one);
  try {
    return json(one) ?? String(one);
  } catch (error) {
    // A getter or a `toJSON` of the app's own threw.
    return `[an object that cannot be shown: ${String(error)}]`;
  }
}

/** What each placeholder of a format makes of what stands for it. */
const PLACES = {
  s: word,
  d: (one) => (typeof one === "symbol" ? "NaN" : String(Number(one))),
  i: (one) => (typeof one === "symbol" ? "NaN" : String(Number.parseInt(String(one), 10))),
  f: (one) => (typeof one === "symbol" ? "NaN" : String(Number.parseFloat(String(one)))),
  j: word,
  o: word,
  O: word,
  // Style, which text has none of.
  c: () => "",
};

/** What `console.log(...said)` says, as one text: `%s` and its like stand for what follows, as in a browser. */
export function worded(said) {
  const [format, ...rest] = said;
  if (typeof format !== "string" || !format.includes("%") || rest.length === 0) return said.map(word).join(" ");
  const text = format.replace(/%([sdifjoOc%])/g, (whole, place) => {
    if (place === "%") return "%";
    return rest.length === 0 ? whole : PLACES[place](rest.shift());
  });
  return [text, ...rest.map(word)].join(" ");
}
