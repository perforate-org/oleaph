// What the console knows and shows. One place, so that every view reads the same.
import { computed, host, signal, UrlScheme } from "nsh";

import type { Answer, Apps, Linking, Overview, Track, Wish } from "./api";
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
export const PAGES = ["overview", "committee", "apps", "link", "nodes", "shards"] as const;
export type Page = (typeof PAGES)[number];

/** The pages that only a space of one kind has. */
const OF: { readonly [page in Page]?: Space["assurance"] } = { committee: "bft", apps: "cft", link: "cft" };

/** A page, and the app that it is about, if it is about one. */
interface Place {
  readonly page: Page;
  readonly app: string | null;
}

/** The address of `place`, after its `#`. An app's name has no character that it escapes. */
const addressOf = ({ page, app }: Place) => (app === null ? page : `${page}/${app}`);

/** The place that the browser's address names. */
function addressed(): Place {
  const [name, app] = (UrlScheme.url()?.split("#", 2)[1] ?? "").split("/", 2);
  const page = PAGES.find((one) => one === name) ?? "overview";
  return { page, app: (page === "apps" || page === "link") && app ? app : null };
}

const opened = signal<Place>(addressed());

/** Whether `of` has the page `page`. */
export function has(of: Space | null, page: Page): boolean {
  const kind = OF[page];
  return kind === undefined || kind === of?.assurance;
}

/** The page that the console shows. */
export const page = computed<Page>(() => (has(space(), opened().page) ? opened().page : "overview"));

/** The name of the app that the page is about, if it is about one. */
export const app = computed<string | null>(() => opened().app);

export function turnTo(page: Page, app: string | null = null) {
  const to = { page, app };
  if (addressOf(to) !== addressOf(opened())) {
    opened.set(to);
    UrlScheme.setUrl(`#${addressOf(to)}`, { history: "push" });
    void ask();
  }
  sidebarOpen.set(false);
}

const follow = () => {
  opened.set(addressed());
  void ask();
};
UrlScheme.on("change", follow);
// So comes a step back to before the page was reloaded.
UrlScheme.on("open", follow);

export function choose(id: string) {
  chosen.set(id);
  sidebarOpen.set(false);
  if (app() === null) {
    void ask();
  } else {
    // Another space has other apps.
    turnTo("apps");
  }
}

/** What the node tells of a space when it is asked for `name`, which stays fresh for `fresh`. */
function telling<T>(name: string, fresh: number) {
  const told = signal<{ readonly of: string; readonly at: number; readonly value: T } | null>(null);
  return {
    /** That of the space the console shows: nothing until the node said. */
    value: computed<T | null>(() => {
      const last = told();
      return last !== null && last.of === space()?.id ? last.value : null;
    }),
    /** Asks the node for it, unless it is known and still fresh. */
    async ask() {
      const of = space()?.id;
      const last = told();
      if (of === undefined || (last?.of === of && Date.now() - last.at < fresh)) {
        return;
      }
      const value = (await host.call(name, of)) as T | null;
      if (value !== null) {
        told.set({ of, at: Date.now(), value });
      }
    },
  };
}

const history = telling<Track>("history", FRESH);
const installed = telling<Apps>("apps", 0);

/** What the node served of the space over the last day. */
export const track = history.value;
/** The apps of the space. */
export const apps = installed.value;

/** Asks the node for what the page shows besides the overview. */
async function ask() {
  await (page() === "apps" || page() === "link" ? installed.ask() : history.ask());
}

/** Has the jobs of a repository put versions of an app, as `wish` says. */
export async function link(wish: Wish): Promise<Linking> {
  return (await host.call("link", wish)) as Linking;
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
  await ask();
  next = setTimeout(look, EVERY);
}

/** Has this browser forget its key. */
export async function leave() {
  await host.call("leave");
  session.set({ state: "opening" });
  await look();
}
