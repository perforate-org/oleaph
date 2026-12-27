// What the console knows and shows. One place, so that every view reads the same.
import { computed, host, signal, UrlScheme } from "nsh";

import type { Answer, Overview, Track } from "./api";
import { type Space, spacesOf } from "./spaces";

/** How long the console waits before it asks the node again. */
const EVERY = 5_000;
/** How long what it drew of the past stays: the node adds to it once a minute. */
const FRESH = 60_000;

/** Whether the browser is let in, and what it last saw. */
export type Session =
  | { readonly state: "opening" }
  | { readonly state: "out"; readonly why: string }
  | {
      readonly state: "in";
      readonly operator: string;
      readonly overview: Overview;
      /** Why the node has not answered since, if it has not. */
      readonly away: string | null;
    }
  /** It never answered. */
  | { readonly state: "away"; readonly why: string };

export const session = signal<Session>({ state: "opening" });
/** On a phone, whether the sidebar is out. */
export const sidebarOpen = signal(false);

/** The space that was chosen, by its id. */
const chosen = signal<string | null>(null);

export const overview = computed(() => {
  const now = session();
  return now.state === "in" ? now.overview : null;
});

export const spaces = computed(() => {
  const seen = overview();
  return seen === null ? [] : spacesOf(seen);
});

/** The space the console shows: the first, until one is chosen. */
export const space = computed<Space | null>(() => {
  const all = spaces();
  return all.find(({ id }) => id === chosen()) ?? all[0] ?? null;
});

/** What the console may show. */
export const PAGES = ["overview", "committee", "nodes", "shards"] as const;
export type Page = (typeof PAGES)[number];

/** The page that the browser's address names. */
function addressed(): Page {
  const name = UrlScheme.url()?.split("#", 2)[1];
  return PAGES.find((page) => page === name) ?? "overview";
}

const opened = signal<Page>(addressed());

/** The page that the console shows. Only a BFT space has a committee. */
export const page = computed<Page>(() =>
  opened() === "committee" && space()?.assurance !== "bft" ? "overview" : opened(),
);

export function turnTo(to: Page) {
  if (to !== opened()) {
    opened.set(to);
    UrlScheme.setUrl(`#${to}`, { history: "push" });
  }
  sidebarOpen.set(false);
}

const follow = () => opened.set(addressed());
UrlScheme.on("change", follow);
// So comes a step back to before the page was reloaded.
UrlScheme.on("open", follow);

export function choose(id: string) {
  chosen.set(id);
  sidebarOpen.set(false);
  void trace();
}

/** What the node served of a space over the last day, and when it said so. */
const traced = signal<{ readonly of: string; readonly at: number; readonly track: Track } | null>(null);

/** That of the space the console shows: nothing until the node said. */
export const track = computed<Track | null>(() => {
  const seen = traced();
  return seen !== null && seen.of === space()?.id ? seen.track : null;
});

/** Asks the node for it, unless it is known and still fresh. */
async function trace() {
  const of = space()?.id;
  const seen = traced();
  if (of === undefined || (seen?.of === of && Date.now() - seen.at < FRESH)) {
    return;
  }
  const told = (await host.call("history", of)) as Track | null;
  if (told !== null) {
    traced.set({ of, at: Date.now(), track: told });
  }
}

/** What follows from `answer`, for who saw `before`. */
export function after(before: Session, answer: Answer): Session {
  if (answer.state !== "away") {
    return answer.state === "in" ? { ...answer, away: null } : answer;
  }
  // What was seen last still says more than nothing.
  return before.state === "in" ? { ...before, away: answer.why } : answer;
}

let next: number | undefined;

/** Asks the node what it sees, now and then again and again. */
export async function look() {
  clearTimeout(next);
  const answer = (await host.call("overview")) as Answer;
  session.set(after(session(), answer));
  await trace();
  next = setTimeout(look, EVERY);
}

/** Has this browser forget its key. */
export async function leave() {
  await host.call("leave");
  session.set({ state: "opening" });
  await look();
}
