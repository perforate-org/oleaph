// What the console knows and shows. One place, so that every view reads the same.
import { computed, host, signal } from "nsh";

import type { Answer, Overview } from "./api";
import { type Space, spacesOf } from "./spaces";

/** How long the console waits before it asks the node again. */
const EVERY = 5_000;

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

export function choose(id: string) {
  chosen.set(id);
  sidebarOpen.set(false);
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
  next = setTimeout(look, EVERY);
}

/** Has this browser forget its key. */
export async function leave() {
  await host.call("leave");
  session.set({ state: "opening" });
  await look();
}
