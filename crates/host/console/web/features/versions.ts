// The apps of a space: their versions, where those came from, and what may put more.
import type { App, Apps, Author, Change, Code, Home, Publisher } from "./api";
import { lasting } from "./nodes";
import type { Health } from "./spaces";
import { failing } from "./stages";

/** A version of an app that is kept, and what first put it, if that is still known. */
export interface Version {
  readonly id: string;
  readonly standing: "live" | "rolling" | "candidate" | "previous";
  readonly put: Change | null;
}

/** Whether `change` put its version somewhere, rather than let nobody ask the app for a while. */
function puts({ change }: Change): boolean {
  return !/^(paused|unpaused|pauses):/.test(change);
}

/** The versions of `app`: the live one, the one on its way, those to try, and those before it. */
export function versionsOf(app: App): readonly Version[] {
  const each = (ids: readonly string[], standing: Version["standing"]) =>
    ids.map((id): Version => ({
      id,
      standing,
      put: app.history.findLast((of) => of.version === id && of.change !== "switched" && puts(of)) ?? null,
    }));
  return [
    ...each(app.live === null ? [] : [app.live], "live"),
    ...each(app.rollout === null ? [] : [app.rollout.version], "rolling"),
    ...each(app.tried, "candidate"),
    ...each(app.before, "previous"),
  ];
}

/** How `app` is: whether a version of it runs. */
export function standing(app: App): Health {
  return app.live === null ? { tone: "none", word: "No version" } : { tone: "ok", word: "Live" };
}

/** Whether the live version of `app` has vulnerabilities by the Go that it was built with. */
export function outdated({ built }: App): boolean {
  return (built?.flaws?.length ?? 0) > 0;
}

/** `version` of Go as people write it: Go 1.27.5. */
export function goOf(version: string): string {
  return version.replace(/^go/, "Go ");
}

/** The page that tells of the vulnerability `id`. */
export function flawUrl(id: string): string {
  return `https://pkg.go.dev/vuln/${id}`;
}

/** A repository whose jobs put versions of an app, or a machine that does. */
export interface Supplier extends Home {
  /** A repository's name when a job of it last put a version, or its number until one did. */
  readonly name: string;
  readonly publishers: readonly Publisher[];
}

/** The start of a principal, which is enough to tell a few apart. */
function short(principal: string): string {
  return `${principal.split("-", 2).join("-")}…`;
}

const SERVICES = { github: "GitHub", gitlab: "GitLab", key: "Key" } as const;

/** What the service of `home` is called. */
export function serviceOf({ service }: Home): string {
  return SERVICES[service];
}

const same = (one: Home, other: Home) => one.issuer === other.issuer && one.repository === other.repository;

/** The repositories and the machines that put versions of `app`. */
export function suppliersOf(app: App): readonly Supplier[] {
  const firsts = app.publishers.filter((one, at) => app.publishers.findIndex((other) => same(one, other)) === at);
  return firsts.map(({ service, issuer, repository }) => {
    const home = { service, issuer, repository };
    const job = app.history.map(({ by }) => by).find((by) => by.kind === "publisher" && same(by, home));
    return {
      ...home,
      name: repository === null ? short(issuer) : job?.kind === "publisher" ? job.name : `Repository ${repository}`,
      publishers: app.publishers.filter((publisher) => same(publisher, home)),
    };
  });
}

/** Whose code a job runs, in words. */
export function codeOf(code: Code | null): string {
  const { kind, name } = code ?? { kind: "pull", name: null };
  switch (kind) {
    case "branch":
      return `Branch ${name}`;
    case "tag":
      return name === null ? "Any tag" : `Tag ${name}`;
    case "environment":
      return `Environment ${name}`;
    case "pull":
      return name === null ? "Pull requests" : `Pull request ${name}`;
    case "merged":
      return `Merged into ${name}`;
  }
}

const COMES_TO = { live: "Live", candidate: "Candidate", pull: "App of its own" } as const;

/** What becomes of the versions that `publisher` puts. */
export function comesTo({ may }: Publisher): string {
  return COMES_TO[may];
}

const FOUND = {
  onward: "Committee",
  failing: "Committee: failed too many people",
  elsewhere: "Committee: stopped on another shard",
} as const;

/** Who `by` is, in words. */
export function authorOf(by: Author): string {
  switch (by.kind) {
    case "operator":
      return "Operator";
    case "controller":
      return `Controller ${short(by.principal)}`;
    case "publisher":
      return by.service === "key" ? `Key ${short(by.issuer)}` : by.name;
    case "rollout":
      return failing(by.failed);
    case "committee":
      return FOUND[by.found];
  }
}

const GITHUB = "https://token.actions.githubusercontent.com";

/** Where a browser finds the commit that a job of `by` ran, if that is known. */
export function commitUrl(by: Author): string | null {
  if (by.kind !== "publisher" || !/^[0-9a-f]+$/.test(by.commit)) {
    return null;
  }
  const name = by.name.split("/").map(encodeURIComponent).join("/");
  if (by.service === "gitlab") {
    return `${by.issuer}/${name}/-/commit/${by.commit}`;
  }
  return by.issuer === GITHUB ? `https://github.com/${name}/commit/${by.commit}` : null;
}

const DONE: { readonly [change in Change["change"]]?: string } = {
  live: "Published",
  tried: "Added candidate",
  switched: "Switched to",
  shadow: "Tried in shadow",
  "100%": "Rolled out",
  stopped: "Stopped",
  held: "Held",
  resumed: "Resumed",
};

/** What `change` did, in words. */
export function done({ change }: Change): string {
  const [, what, asked = "", until] = /^(paused|unpaused|pauses):([^@]*)(?:@(\d+))?$/.exec(change) ?? [];
  if (what === "paused") {
    return `Paused ${asked.replace("+", " ")} until ${dated(Number(until))}`;
  }
  if (what !== undefined) {
    return what === "unpaused" ? `Unpaused ${asked.replace("+", " ")}` : "Unpaused";
  }
  return DONE[change] ?? `Rolled out to ${change}`;
}

/** How long before `now` the moment `at` was. */
export function ago(at: number, now: number): string {
  return now - at < 60_000 ? "Just now" : `${lasting(now - at)} ago`;
}

/** `moment` as the calendar and the clock on the wall show it. */
export function dated(moment: number): string {
  return new Date(moment).toLocaleString("en-US", { dateStyle: "medium", timeStyle: "short" });
}

/** An app with its name, and the change that made its live version live, if that is known. */
export interface Named {
  readonly name: string;
  readonly app: App;
  readonly since: Change | null;
}

/** The `apps` by their names. */
export function listed(apps: Apps): readonly Named[] {
  return Object.entries(apps)
    .map(([name, app]) => ({
      name,
      app,
      since: app.history.find((of) => of.version === app.live && of.change !== "tried" && puts(of)) ?? null,
    }))
    .sort((one, other) => one.name.localeCompare(other.name, "en", { numeric: true }));
}
