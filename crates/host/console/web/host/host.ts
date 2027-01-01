/**
 * The page the app runs in: it signs what the app asks the node with the
 * browser's key, which the app itself never sees.
 */

import { forget, keep, recall, SessionKey, Signer } from "@oleaph/signer";

import type { Answer, Apps, Finding, Found, GitHub, Labels, Linked, Linking, Logs, Overview, Question, Refused, Sources, Steer, Steering, Track, Wish } from "../features/api.ts";

/** What this browser's key is kept as. */
const OPERATOR = "operator";
/** How a link starts that lets a browser in, after its `#`. */
const INVITE = "#invite=";
/** Where the browser goes to make an app and to pick its repositories. */
const GITHUB = "https://github.com/";
/** What the place that the page was left at is kept as, and what GitHub gave there. */
const LEFT = "left";
const MADE = "made";

/** Who the browser signs as: the same key each time it opens the console. */
async function remembered(): Promise<Signer> {
  const kept = await recall(OPERATOR);
  if (kept !== undefined) {
    return kept;
  }
  const made = Signer.of(await SessionKey.generate());
  await keep(OPERATOR, made);
  return made;
}

/** Why the node refused with `answer`, as it says. */
async function reason(answer: Response): Promise<string> {
  const said: unknown = await answer.json().catch(() => null);
  return typeof said === "object" && said !== null && "error" in said && typeof said.error === "string"
    ? said.error
    : `the node answered ${answer.status}`;
}

/** What it means for the session that the node refused with `answer`. */
async function refusal(answer: Response): Promise<Answer> {
  return { state: answer.status === 401 || answer.status === 403 ? "out" : "away", why: await reason(answer) };
}

/** The secret of the link the page was opened with, which leaves the address. */
function invited(): string | undefined {
  const { hash, pathname, search } = location;
  if (!hash.startsWith(INVITE)) {
    return undefined;
  }
  history.replaceState(history.state, "", pathname + search);
  return hash.slice(INVITE.length);
}

/** Remembers where the page is, for when GitHub sends the browser back. */
function leaving() {
  sessionStorage.setItem(LEFT, location.hash);
}

/** What GitHub gave for the app that was made there. */
interface Made {
  readonly code: string;
  readonly state: string;
}

/** What `what` was kept as, which it is no more. */
function taken(what: string): string | null {
  const kept = sessionStorage.getItem(what);
  sessionStorage.removeItem(what);
  return kept;
}

/**
 * What GitHub sent the browser back with, if it did. The page opens again where it was left: the
 * app reads its address before this does.
 */
function returned(): Made | undefined {
  const said = new URLSearchParams(location.search);
  const [code, state] = [said.get("code"), said.get("state")];
  if (code !== null || said.has("setup_action")) {
    if (code !== null && state !== null) {
      sessionStorage.setItem(MADE, JSON.stringify({ code, state } satisfies Made));
    }
    location.replace(location.pathname + (taken(LEFT) ?? ""));
    return undefined;
  }
  const made = taken(MADE);
  return made === null ? undefined : (JSON.parse(made) as Made);
}

/** Which logs the app asks for. */
interface LogsAsked {
  readonly space: string;
  readonly options: Record<string, string>;
}

/** This browser's dealings with the node that serves the page. */
class Session {
  /** A secret that is still to be handed in. */
  #secret = invited();
  /** An app that the node is still to take. */
  #made = returned();
  #signer: Promise<Signer> | undefined;

  /** What the node sees, or why it does not say. */
  async overview(): Promise<Answer> {
    this.#signer ??= remembered();
    const signer = await this.#signer;
    try {
      const refused = await this.#enrolled(signer);
      if (refused !== undefined) {
        return refused;
      }
      const answer = await signer.fetch("/api/overview");
      if (answer.status === 403) {
        // It is no operator's, as the page to sign in says by itself.
        return { state: "out", why: "" };
      }
      if (!answer.ok) {
        return await refusal(answer);
      }
      const overview = (await answer.json()) as Overview;
      return { state: "in", operator: signer.principal, overview };
    } catch {
      // What `fetch` throws says no more than that nothing answered.
      return { state: "away", why: "" };
    }
  }

  /** What the node tells at `path`: nothing if it does not say. */
  async read<T>(path: string): Promise<T | null> {
    this.#signer ??= remembered();
    const signer = await this.#signer;
    try {
      const answer = await signer.fetch(path);
      return answer.ok ? ((await answer.json()) as T) : null;
    } catch {
      return null;
    }
  }

  /** Has the node do at `path` what `wanted` says: what came of it, as `done` tells, or why nothing did. */
  async #work<T>(path: string, wanted: unknown, done: (answer: unknown) => T): Promise<T | Refused> {
    this.#signer ??= remembered();
    const signer = await this.#signer;
    try {
      const answer = await signer.fetch(path, { method: "POST", body: JSON.stringify(wanted) });
      return answer.ok ? done(await answer.json()) : { state: "refused", why: await reason(answer) };
    } catch {
      return { state: "refused", why: "the node did not answer" };
    }
  }

  /** Has the jobs of the repository that `wish` names put versions of its app. */
  async link(wish: Wish): Promise<Linking> {
    return await this.#work("/api/links", wish, (linked) => ({ state: "linked", linked: linked as Linked }));
  }

  /** Has a version of an app on its way do what `wanted` says. */
  async steer(wanted: Steer): Promise<Steering> {
    return await this.#work("/api/rollouts", wanted, () => ({ state: "steered" }));
  }

  /** What the graph of a space answers to `question`, as this operator was granted to see it. */
  async query(question: Question): Promise<Finding> {
    return await this.#work("/api/queries", question, (found) => ({ state: "found", ...(found as Found) }));
  }

  /** Has the node do `what` with its GitHub App: what it answered, unless it did not. */
  async #errand(what: object): Promise<Response | undefined> {
    this.#signer ??= remembered();
    const signer = await this.#signer;
    return await signer.fetch("/api/github", { method: "POST", body: JSON.stringify(what) }).catch(() => undefined);
  }

  /** The node's GitHub App, after it took one that was just made. */
  async github(): Promise<Sources> {
    const made = this.#made;
    this.#made = undefined;
    if (made === undefined) {
      return await this.#told({ do: "list" }, "failed");
    }
    return await this.#told({ do: "take", ...made }, "refused");
  }

  /** What the node tells of its app after `what`, or that this `state` came of it. */
  async #told(what: object, state: "refused" | "failed"): Promise<Sources> {
    const answer = await this.#errand(what);
    if (answer === undefined) {
      return { state, why: "the node did not answer" };
    }
    return answer.ok
      ? { state: "told", ...((await answer.json()) as GitHub) }
      : { state, why: await reason(answer) };
  }

  /** Has the browser make an app at GitHub, for `organization` or else its user: why it does not, if so. */
  async connect(organization: string | null): Promise<string | null> {
    const answer = await this.#errand({ do: "ask", at: location.origin, ...(organization === null ? {} : { organization }) });
    if (answer?.ok !== true) {
      return answer === undefined ? "the node did not answer" : await reason(answer);
    }
    const { action, manifest } = (await answer.json()) as { action: string; manifest: string };
    const form = Object.assign(document.createElement("form"), { method: "post", action });
    form.append(Object.assign(document.createElement("input"), { type: "hidden", name: "manifest", value: manifest }));
    document.body.append(form);
    leaving();
    form.submit();
    return null;
  }

  /** Has the node keep its GitHub App no more. */
  async disconnect(): Promise<Sources> {
    return await this.#told({ do: "forget" }, "failed");
  }

  /** Hands in the secret, if there is one: what refused it, if anything did. */
  async #enrolled(signer: Signer): Promise<Answer | undefined> {
    if (this.#secret === undefined) {
      return undefined;
    }
    const answer = await signer.fetch("/api/operators", { method: "POST", body: this.#secret });
    if (answer.status >= 500) {
      return await refusal(answer);
    }
    // Taken or spent, it is good for nothing more.
    this.#secret = undefined;
    return answer.ok ? undefined : await refusal(answer);
  }

  /** Forgets the browser's key. The node still has it as an operator's. */
  async leave(): Promise<null> {
    await forget(OPERATOR);
    this.#signer = undefined;
    return null;
  }
}

/** Opens the page of GitHub's at `url`, which leads back here. */
async function pick(url: string): Promise<null> {
  if (url.startsWith(GITHUB)) {
    leaving();
    location.assign(url);
  }
  return null;
}

/** What the app may call. */
export function createHost(): { call(name: string, data?: unknown): Promise<unknown> } {
  const session = new Session();
  const functions = new Map<string, (data: unknown) => Promise<unknown>>([
    ["overview", () => session.overview()],
    // What the node served of a space in the last day.
    ["history", (space) => session.read<Track>(`/api/history/${encodeURIComponent(String(space))}`)],
    ["apps", (space) => session.read<Apps>(`/api/apps/${encodeURIComponent(String(space))}`)],
    ["link", (wish) => session.link(wish as Wish)],
    ["steer", (wanted) => session.steer(wanted as Steer)],
    ["labels", (space) => session.read<Labels>(`/api/labels/${encodeURIComponent(String(space))}`)],
    ["query", (question) => session.query(question as Question)],
    // What the apps of a space logged.
    [
      "logs",
      (asked) => {
        const { space, options } = asked as LogsAsked;
        return session.read<Logs>(`/api/logs/${encodeURIComponent(space)}?${new URLSearchParams(options)}`);
      },
    ],
    ["github", () => session.github()],
    ["connect", (organization) => session.connect(organization as string | null)],
    ["pick", (url) => pick(String(url))],
    ["disconnect", () => session.disconnect()],
    ["leave", () => session.leave()],
  ]);
  return {
    async call(name, data) {
      const asked = functions.get(name);
      if (asked === undefined) {
        throw new Error(`the page has no function ${name}`);
      }
      return await asked(data);
    },
  };
}
