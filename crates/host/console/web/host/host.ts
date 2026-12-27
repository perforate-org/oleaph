/**
 * The page the app runs in: it signs what the app asks the node with the
 * browser's key, which the app itself never sees.
 */

import { forget, keep, recall, SessionKey, Signer } from "@oleaph/signer";

import type { Answer, Overview, Track } from "../features/api.ts";

/** What this browser's key is kept as. */
const OPERATOR = "operator";
/** How a link starts that lets a browser in, after its `#`. */
const INVITE = "#invite=";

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
async function refusal(answer: Response): Promise<Answer> {
  const said: unknown = await answer.json().catch(() => null);
  const why =
    typeof said === "object" && said !== null && "error" in said && typeof said.error === "string"
      ? said.error
      : `the node answered ${answer.status}`;
  return { state: answer.status === 401 || answer.status === 403 ? "out" : "away", why };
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

/** This browser's dealings with the node that serves the page. */
class Session {
  /** A secret that is still to be handed in. */
  #secret = invited();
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

  /** What the node served of the space `id` in the last day: nothing if it does not say. */
  async history(id: string): Promise<Track | null> {
    this.#signer ??= remembered();
    const signer = await this.#signer;
    try {
      const answer = await signer.fetch(`/api/history/${encodeURIComponent(id)}`);
      return answer.ok ? ((await answer.json()) as Track) : null;
    } catch {
      return null;
    }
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

/** What the app may call. */
export function createHost(): { call(name: string, data?: unknown): Promise<unknown> } {
  const session = new Session();
  const functions = new Map<string, (data: unknown) => Promise<unknown>>([
    ["overview", () => session.overview()],
    ["history", (space) => session.history(String(space))],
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
