// The calls of apps that nodes logged, as the console tells of them.
import type { Call, Effort, Level, Printed } from "./api";
import { counted, type Tone } from "./spaces";

/** What logs are asked for. */
export interface Sought {
  /** Those of one app, or of all. */
  readonly app: string | null;
  /** Those of at least this level, or all. */
  readonly level: "warn" | "error" | null;
  /** Those with this text in them. */
  readonly text: string;
  /** How many calls at most. */
  readonly last: number;
}

/** How many more calls are asked for at a time. */
const PAGE = 100;

export const ALL: Sought = { app: null, level: null, text: "", last: PAGE };

/** What happened to the nodes themselves, which they keep as an app's. */
export const EVENTS: Sought = { ...ALL, app: "@node" };

/** What asks for older calls too. */
export function older(sought: Sought): Sought {
  return { ...sought, last: sought.last + PAGE };
}

/** The options of `GET /api/logs/<space>` that ask for `sought`. */
export function optionsOf(sought: Sought): Record<string, string> {
  return {
    last: String(sought.last),
    ...(sought.app === null ? {} : { app: sought.app }),
    ...(sought.level === null ? {} : { level: sought.level }),
    ...(sought.text === "" ? {} : { text: sought.text }),
  };
}

const LEVELS: readonly Level[] = ["debug", "info", "warn", "error"];

/** The line of `call` that matters most, the first of its kind. */
function worst(call: Call): Printed | null {
  return call.lines.reduce<Printed | null>(
    (most, line) => (most !== null && LEVELS.indexOf(line.level) <= LEVELS.indexOf(most.level) ? most : line),
    null,
  );
}

/** How `call` went, by what it came to and what it printed. */
export function toneOf(call: Call): Tone {
  const levels = [call.level, worst(call)?.level];
  return levels.includes("error") ? "bad" : levels.includes("warn") ? "warn" : "ok";
}

/** What `call` came to, in a word. */
export function outcomeOf(call: Call): string {
  const came =
    call.failed !== null ? "Failed" : call.rows !== null ? counted(call.rows, "row") : (call.status?.toString() ?? "Done");
  return call.times > 1 ? `${came} ×${call.times}` : came;
}

/** What the nodes call the database of a space among its apps. */
const DATABASE = "@database";

/** What is shown for `app`. */
export function nameOf(app: string): string {
  return app === DATABASE ? "Database" : app;
}

/** One line that tells the most of `call`, if anything does. */
export function gist(call: Call): string | null {
  return (call.failed ?? worst(call)?.text)?.split("\n", 1)[0] ?? null;
}

/** `micros` microseconds as text. */
export function duration(micros: number): string {
  if (micros < 1_000) {
    return "<1 ms";
  }
  return micros < 1_000_000 ? `${Math.round(micros / 1_000)} ms` : `${(micros / 1_000_000).toFixed(1)} s`;
}

/** What `effort` tells, by name. */
export function factsOf(effort: Effort | null): readonly { readonly label: string; readonly value: string }[] {
  if (effort === null) {
    return [];
  }
  const { waited, read, indexes } = effort;
  return [
    { label: "Rows read", value: read.toLocaleString("en-US") },
    { label: indexes.length > 1 ? "Indexes" : "Index", value: indexes.join(", ") || "None" },
    ...(waited > 0 ? [{ label: "Waited", value: duration(waited) }] : []),
  ];
}

/** What a call printed, or how many lines were not kept there. */
export type Part = Printed | { readonly number: number; readonly left: number };

/** The lines of `call`, with what is missing between them. */
export function partsOf(call: Call): readonly Part[] {
  let next = 0;
  const parts = call.lines.flatMap((line): readonly Part[] => {
    const left = line.number - next;
    const from = next;
    next = line.number + 1;
    return left > 0 ? [{ number: from, left }, line] : [line];
  });
  return next < call.printed ? [...parts, { number: next, left: call.printed - next }] : parts;
}

export interface Keyed {
  readonly key: string;
  readonly call: Call;
}

/** The calls of a day. */
export interface Day {
  readonly name: string;
  readonly calls: readonly Keyed[];
}

/** `calls` by the day each began on, in the order they come in. `now` is today. */
export function byDay(calls: readonly Call[], now: number): readonly Day[] {
  const days = new Map<string, Keyed[]>();
  const seen = new Map<string, number>();
  // Of calls that are alike the oldest is told apart first, so that a new one takes no other's key.
  for (const call of calls.toReversed()) {
    const alike = [call.at, call.app, call.request, call.shard, call.asked].join(" ");
    const count = seen.get(alike) ?? 0;
    seen.set(alike, count + 1);
    const name = dayOf(call.at, now);
    const day = days.get(name) ?? [];
    days.set(name, day);
    day.push({ key: `${alike} ${count}`, call });
  }
  return [...days].map(([name, of]) => ({ name, calls: of.toReversed() })).toReversed();
}

function dayOf(at: number, now: number): string {
  const day = new Date(at);
  return day.toDateString() === new Date(now).toDateString()
    ? "Today"
    : day.toLocaleDateString("en-GB", { day: "numeric", month: "long", year: "numeric" });
}
