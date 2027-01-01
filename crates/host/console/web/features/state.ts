// What the console knows and shows. One place, so that every view reads the same.
import { computed, host, signal, UrlScheme } from "nsh";

import type { Answer, Apps, Finding, Labels, Linking, Logs, Overview, Question, Sources, Steer, Steering, Track, Wish } from "./api";
import { ALL, EVENTS, optionsOf, type Sought } from "./calls";
import { type Space, spacesOf } from "./spaces";

/** How long the console waits before it asks the node again. */
const EVERY = 5_000;
/** How long what it drew of the past stays: the node adds to it once a minute. */
const FRESH = 60_000;
/** How long the operator pauses before what they typed is searched for. */
const PAUSE = 300;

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

export const overview = computed(() => {
  const now = session();
  return now.state === "in" ? now.overview : null;
});

export const spaces = computed(() => {
  const seen = overview();
  return seen === null ? [] : spacesOf(seen);
});

/** What the console may show. */
export const PAGES = ["overview", "graph", "logs", "committee", "apps", "link", "nodes", "shards", "events", "github"] as const;
export type Page = (typeof PAGES)[number];

/** Those that are about the cluster, whichever space is shown. */
export const OF_CLUSTER: readonly Page[] = ["nodes", "shards", "events", "github"];

/** The pages that only a space of one kind has. */
const OF: { readonly [page in Page]?: Space["assurance"] } = { committee: "bft", link: "cft" };

/** A page, the space that is chosen by its name, and the app that the page is about, if it is about one. */
interface Place {
  /** Empty until one is chosen. */
  readonly space: string;
  readonly page: Page;
  readonly app: string | null;
}

/** The address of `place`, after its `#`. An app's name has no character that it escapes. */
const addressOf = ({ space, page, app }: Place) =>
  [encodeURIComponent(space), page, ...(app === null ? [] : [app])].join("/");

/** What `part` of an address says: nothing if it is not of one. */
function decoded(part: string): string {
  try {
    return decodeURIComponent(part);
  } catch {
    return "";
  }
}

/** The place that the browser's address names. */
function addressed(): Place {
  const [space = "", name, app] = (UrlScheme.url()?.split("#", 2)[1] ?? "").split("/", 3);
  const page = PAGES.find((one) => one === name) ?? "overview";
  return { space: decoded(space), page, app: (page === "apps" || page === "link") && app ? app : null };
}

const opened = signal<Place>(addressed());

/** The space the console shows: the first, until one is chosen. */
export const space = computed<Space | null>(() => {
  const all = spaces();
  return all.find(({ name }) => name === opened().space) ?? all[0] ?? null;
});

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
  go({ space: space()?.name ?? "", page, app });
}

function go(to: Place) {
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
  const to = spaces().find((one) => one.id === id);
  if (to !== undefined) {
    // Another space has other apps, and may not have the page.
    go({ space: to.name, page: has(to, page()) ? page() : "overview", app: null });
  }
}

/** What the node tells of a space when it is asked for `name`, which stays `fresh` for so long. */
function telling<T>(name: string, fresh: (value: T) => number) {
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
      if (of === undefined || (last?.of === of && Date.now() - last.at < fresh(last.value))) {
        return;
      }
      const value = (await host.call(name, of)) as T | null;
      if (value !== null) {
        told.set({ of, at: Date.now(), value });
      }
    },
  };
}

const history = telling<Track>("history", () => FRESH);
const installed = telling<Apps>("apps", () => 0);

/** What the node served of the space over the last day. */
export const track = history.value;
/** The apps of the space. */
export const apps = installed.value;

// Who sees nothing waits for an owner to grant it.
const marked = telling<Labels>("labels", ({ sees }) => (sees === "nothing" ? 0 : FRESH));

/** The labels of the space that this operator was granted to see. */
export const labels = marked.value;

/** What the graph of the space answers to `question`. */
export async function query(question: Omit<Question, "space">): Promise<Finding> {
  return (await host.call("query", { space: space()?.name ?? "", ...question })) as Finding;
}

/** The node's GitHub App, and when it told of it: nothing until it did. */
const connected = signal<{ readonly at: number; readonly value: Sources } | null>(null);
/** Whether it is being asked. */
let asking = false;

/** The node's GitHub App and the repositories that it reads. */
export const github = computed<Sources | null>(() => connected()?.value ?? null);

/** Asks the node for its GitHub App, as GitHub has it now. */
export async function reconnect() {
  if (!asking) {
    asking = true;
    connected.set({ value: (await host.call("github")) as Sources, at: Date.now() });
    asking = false;
  }
}

/** Asks it, unless what it told is fresh. What failed is left to be read. */
async function refresh() {
  const last = connected();
  if (last === null || (last.value.state === "told" && Date.now() - last.at >= FRESH)) {
    await reconnect();
  }
}

/** Has the browser make an app at GitHub, for `organization` if it names one: why it does not, if so. */
export async function connect(organization: string): Promise<string | null> {
  return (await host.call("connect", organization.trim() || null)) as string | null;
}

/** Leaves for the page of GitHub's to pick the repositories of the node's app at. */
export async function pick() {
  const now = github();
  if (now?.state === "told" && now.app !== null) {
    await host.call("pick", now.app.picking);
  }
}

/** Has the node forget its GitHub App. */
export async function disconnect() {
  connected.set({ value: (await host.call("disconnect")) as Sources, at: Date.now() });
}

/** The repository that the page to link one starts with. */
let wanted = "";

/** Turns to the page that links the repository at `url`. */
export function linkTo(url: string) {
  wanted = url;
  turnTo("link");
}

/** The repository that was asked for, once. */
export function asked(): string {
  const url = wanted;
  wanted = "";
  return url;
}

/** Asks the node for what the page shows besides the overview. */
async function ask() {
  const now = page();
  await Promise.all([
    listed() !== null ? read() : now === "apps" || now === "link" ? installed.ask() : history.ask(),
    ...(now === "graph" ? [marked.ask()] : []),
    ...(now === "github" || now === "link" ? [refresh()] : []),
  ]);
}

/** Has the jobs of a repository put versions of an app, as `wish` says. */
export async function link(wish: Wish): Promise<Linking> {
  return (await host.call("link", wish)) as Linking;
}

/** Has the version of an app on its way do what `wanted` says, and looks what came of it. */
export async function steer(wanted: Steer): Promise<Steering> {
  const answer = (await host.call("steer", wanted)) as Steering;
  await ask();
  return answer;
}

/** Whose logs the page that is open lists: those of the space, or of the nodes, which are of none. */
const listed = computed<string | null>(() =>
  page() === "events" ? "events" : page() === "logs" ? (space()?.id ?? null) : null,
);

/** Which logs were asked for last, and whose: another space has other apps. */
const narrowed = signal<{ readonly of: string; readonly sought: Sought } | null>(null);
/** Which logs the console shows. */
export const sought = computed<Sought>(() => {
  const last = narrowed();
  return last !== null && last.of === listed() ? last.sought : page() === "events" ? EVENTS : ALL;
});
const gathered = signal<{ readonly of: string; readonly logs: Logs } | null>(null);

/** Those: nothing until the nodes told. */
export const logs = computed<Logs | null>(() => {
  const seen = gathered();
  return seen !== null && seen.of === listed() ? seen.logs : null;
});

let pause: number | undefined;

/** Has the console show other logs, which are as before but for `change`. */
export function seek(change: Partial<Sought>) {
  const of = listed();
  if (of === null) {
    return;
  }
  narrowed.set({ of, sought: { ...sought(), ...change } });
  clearTimeout(pause);
  pause = setTimeout(read, change.text === undefined ? 0 : PAUSE);
}

/** Asks the node for the logs. */
async function read() {
  const of = listed();
  const asked = sought();
  if (of === null) {
    return;
  }
  // The nodes ask for a space in any case.
  const told = (await host.call("logs", { space: of === "events" ? "0" : of, options: optionsOf(asked) })) as Logs | null;
  // Others may have been asked for since.
  if (told !== null && of === listed() && asked === sought()) {
    gathered.set({ of, logs: told });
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
  await ask();
  next = setTimeout(look, EVERY);
}

/** Has this browser forget its key. */
export async function leave() {
  await host.call("leave");
  connected.set(null);
  session.set({ state: "opening" });
  await look();
}
