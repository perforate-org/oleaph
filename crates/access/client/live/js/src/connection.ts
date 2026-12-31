/** The one connection over which a page follows all that it does. */

import { type Asked, query, ready, type Signs } from "./asked.ts";
import { type Answer, type Followed, Question, Refused } from "./followed.ts";

/** The path at which a server is asked to follow, at every origin. */
const LIVE = "/_live";

/** How long a page waits before it connects again, at first and at most, in milliseconds. */
const FIRST_WAIT = 250;
const LONGEST_WAIT = 30_000;

/** The status of what a signature speaks for no longer. */
const EXPIRED = 401;

/** How long nothing may tell that the answers still stand until they may not. */
const PATIENCE = 12_000;

/** How long the server may say nothing at all until the connection is given up. */
const SILENCE = 25_000;

/**
 * Whether what a page shows is what the server has: `current`, or `behind`
 * while it cannot tell, or `connecting` until it is told for the first time.
 */
export type Status = "connecting" | "current" | "behind";

/** How to connect. */
export interface Connecting {
  /** The origin of the server, where the page's own is another. */
  readonly origin?: string;
  /** Who signs each request. */
  readonly by?: Signs;
  /** What opens a WebSocket to a URL, where the global one is not to. */
  readonly open?: (url: string) => WebSocket;
}

/** What the server says. */
type Said = Partial<Answer> & {
  readonly name?: string;
  readonly moment?: number;
  readonly ended?: string;
  readonly why?: string;
};

type Timer = ReturnType<typeof setTimeout>;

/** Follows requests of a server, all over one WebSocket that it opens again when it breaks. */
export class Connection {
  readonly #origin: string;
  readonly #by: Signs | undefined;
  readonly #open: (url: string) => WebSocket;
  /** What is followed, by the name the server has for it. */
  readonly #followed = new Map<string, Question>();
  readonly #names = new Map<Question, string>();
  /** The requests asked for, so that those who want the same share it. */
  readonly #questions = new Map<string, Question>();
  /** When each is to be signed again. */
  readonly #signing = new Map<string, Timer>();
  readonly #watching = new Set<(status: Status) => void>();
  /** The answers that hold once a moment is told. */
  #coming = new Map<string, Answer>();
  /** Each answer as it was told last: another connection tells it again. */
  readonly #last = new Map<string, string>();
  /** Those whose signature expired, until they are answered again. */
  readonly #expired = new Set<string>();
  #socket: WebSocket | undefined;
  #status: Status = "connecting";
  #named = 0;
  #tries = 0;
  #again: Timer | undefined;
  #patience: Timer | undefined;
  #silence: Timer | undefined;

  constructor({ origin, by, open }: Connecting = {}) {
    this.#origin = origin ?? globalThis.location.origin;
    this.#by = by;
    this.#open = open ?? ((url) => new WebSocket(url));
  }

  /** The answer to a `GET` of `path`, or to another request that only reads. */
  live<T = unknown>(asked: string | Asked): Followed<T> {
    const request = typeof asked === "string" ? { path: asked } : asked;
    const { path, method = "GET", headers = {}, body = "" } = request;
    const key = JSON.stringify([path, method, Object.entries(headers).sort(), body]);
    let question = this.#questions.get(key);
    if (question === undefined) {
      question = new Question(request, {
        begin: (begun) => {
          this.#questions.set(key, begun);
          this.#begin(begun);
        },
        end: (ended) => {
          if (this.#questions.get(key) === ended) {
            this.#questions.delete(key);
          }
          this.#end(ended);
        },
      });
    }
    return question as Followed<T>;
  }

  /** The answer of `space` to a query in GQL, whose `$name`s are `parameters`. */
  gql<T = unknown>(space: string, text: string, parameters: Readonly<Record<string, unknown>> = {}): Followed<T> {
    return this.live(query("gql", space, text, parameters));
  }

  /** The answer of `space` to a `SELECT` in SQL, whose `$1` is the first of `parameters`. */
  sql<T = unknown>(space: string, text: string, parameters: readonly unknown[] = []): Followed<T> {
    return this.live(query("sql", space, text, parameters));
  }

  /** Whether what it told last still stands. */
  get status(): Status {
    return this.#status;
  }

  /** Has `watch` told whenever the status changes, until what this returns is called. */
  watch(watch: (status: Status) => void): () => void {
    this.#watching.add(watch);
    return () => this.#watching.delete(watch);
  }

  #begin(question: Question): void {
    this.#named += 1;
    const name = String(this.#named);
    this.#followed.set(name, question);
    this.#names.set(question, name);
    if (this.#socket?.readyState === WebSocket.OPEN) {
      void this.#follow(name, question);
    } else if (this.#socket === undefined && this.#again === undefined) {
      this.#connect();
    }
  }

  #end(question: Question): void {
    const name = this.#names.get(question);
    if (name === undefined) {
      return;
    }
    this.#forget(name, question);
    if (this.#followed.size === 0) {
      this.#rest();
    } else {
      this.#say({ leave: name });
    }
  }

  #forget(name: string, question: Question): void {
    this.#followed.delete(name);
    this.#names.delete(question);
    this.#coming.delete(name);
    this.#last.delete(name);
    this.#expired.delete(name);
    clearTimeout(this.#signing.get(name));
    this.#signing.delete(name);
  }

  /** Says that it follows `question` as `name`, and again before the signature expires. */
  async #follow(name: string, question: Question): Promise<void> {
    const socket = this.#socket;
    clearTimeout(this.#signing.get(name));
    try {
      const { asked, again } = await ready(question.asked, this.#origin, this.#by);
      if (this.#followed.get(name) !== question || this.#socket !== socket) {
        return;
      }
      this.#say({ follow: name, ...asked });
      if (again !== undefined) {
        this.#signing.set(name, setTimeout(() => void this.#follow(name, question), again));
      }
    } catch (thrown) {
      if (this.#followed.get(name) === question) {
        this.#refuse(name, new Refused(thrown instanceof Error ? thrown.message : String(thrown)));
      }
    }
  }

  #say(message: object): void {
    if (this.#socket?.readyState === WebSocket.OPEN) {
      this.#socket.send(JSON.stringify(message));
    }
  }

  #connect(): void {
    clearTimeout(this.#again);
    this.#again = undefined;
    const url = new URL(LIVE, this.#origin);
    url.protocol = url.protocol === "http:" ? "ws:" : "wss:";
    const socket = this.#open(url.href);
    this.#socket = socket;
    this.#coming = new Map();
    this.#hear();
    socket.onopen = () => {
      for (const [name, question] of this.#followed) {
        void this.#follow(name, question);
      }
    };
    socket.onmessage = ({ data }) => {
      if (this.#socket === socket) {
        this.#hear();
        this.#heard(JSON.parse(data as string) as Said);
      }
    };
    // One that fails closes too.
    socket.onclose = () => this.#lost(socket);
  }

  /** Has the connection given up unless something is heard for so long. */
  #hear(): void {
    clearTimeout(this.#silence);
    const socket = this.#socket;
    this.#silence = setTimeout(() => {
      socket?.close();
      // A close that the server does not answer takes long.
      this.#lost(socket);
    }, SILENCE);
  }

  #lost(socket: WebSocket | undefined): void {
    if (socket === undefined || this.#socket !== socket) {
      return;
    }
    this.#socket = undefined;
    clearTimeout(this.#silence);
    for (const timer of this.#signing.values()) {
      clearTimeout(timer);
    }
    if (this.#followed.size === 0) {
      return;
    }
    if (this.#status === "current") {
      this.#become("behind");
    }
    const wait = Math.min(FIRST_WAIT * 2 ** this.#tries, LONGEST_WAIT);
    this.#tries += 1;
    // Not all pages at once, when the server comes back.
    this.#again = setTimeout(() => this.#connect(), wait * (0.5 + Math.random() / 2));
  }

  /** Lets go of the connection, as nothing is followed any more. */
  #rest(): void {
    const socket = this.#socket;
    this.#socket = undefined;
    socket?.close();
    for (const timer of [this.#again, this.#patience, this.#silence]) {
      clearTimeout(timer);
    }
    this.#again = undefined;
    this.#tries = 0;
    this.#become("connecting");
  }

  #heard({ name, moment, ended, why, ...answer }: Said): void {
    const question = ended === undefined ? undefined : this.#followed.get(ended);
    if (name !== undefined) {
      this.#coming.set(name, answer as Answer);
      this.#expired.delete(name);
    } else if (ended !== undefined && question !== undefined) {
      if (answer.status === EXPIRED && this.#by !== undefined && !this.#expired.has(ended)) {
        // As when the device slept: whoever signs may still do so, once.
        this.#expired.add(ended);
        void this.#follow(ended, question);
        return;
      }
      this.#refuse(ended, new Refused(why ?? "the server ended it", answer.status));
    } else if (moment !== undefined) {
      this.#stand(new Date(moment));
    }
  }

  /** Tells everybody of the answers that came: together they stand at `moment`. */
  #stand(moment: Date): void {
    this.#tries = 0;
    clearTimeout(this.#patience);
    this.#patience = setTimeout(() => this.#become("behind"), PATIENCE);
    const coming = this.#coming;
    this.#coming = new Map();
    // Whoever is shown an answer can ask whether it is current.
    this.#become("current");
    for (const [name, answer] of coming) {
      const told = JSON.stringify(answer);
      const question = this.#followed.get(name);
      if (question !== undefined && this.#last.get(name) !== told) {
        this.#last.set(name, told);
        question.answered(answer, moment);
      }
    }
  }

  #refuse(name: string, why: Refused): void {
    this.#last.delete(name);
    this.#followed.get(name)?.refused(why);
  }

  #become(status: Status): void {
    if (this.#status !== status) {
      this.#status = status;
      for (const watch of [...this.#watching]) {
        watch(status);
      }
    }
  }
}
