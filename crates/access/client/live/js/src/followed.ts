/** One request that is followed, by as many as want its answer. */

import type { Asked } from "./asked.ts";

/** What goes with an answer. */
export interface Info {
  readonly status: number;
  readonly headers: Headers;
  /** The moment that the answer is of. */
  readonly moment: Date;
}

/** Why a request has no answer that could be shown. */
export class Refused extends Error {
  /** The HTTP status, if the server gave one. */
  readonly status: number | undefined;

  constructor(why: string, status?: number) {
    super(why);
    this.name = "Refused";
    this.status = status;
  }
}

/** Is given each answer, as it changes. */
type Show<T> = (value: T, info: Info) => void;
/** Is told why there is none. */
type Fail = (why: Refused) => void;

/** What the server says of an answer. */
export interface Answer {
  readonly status: number;
  readonly headers: Readonly<Record<string, string>>;
  readonly body?: string;
  readonly base64?: string;
}

/** The bytes that `base64` holds. */
function bytes(base64: string): Uint8Array {
  return Uint8Array.from(atob(base64), (character) => character.charCodeAt(0));
}

/** What the body of `answer` is: of JSON its value, else its text or its bytes. */
function valueOf({ headers, body, base64 }: Answer): unknown {
  if (base64 !== undefined) {
    return bytes(base64);
  }
  const [type = ""] = (headers["content-type"] ?? "").split(";");
  const isJson = /^\s*application\/(?:[^\s+]+\+)?json\s*$/i.test(type);
  return isJson ? JSON.parse(body ?? "null") : (body ?? "");
}

/** The last that was told: an answer, or why there is none. */
type Told = { readonly value: unknown; readonly info: Info } | Refused;

interface Watcher {
  readonly show: Show<unknown>;
  readonly fail: Fail | undefined;
}

/** What follows requests: a connection. */
export interface Follows {
  /** That somebody wants the answer of `question` from now on. */
  begin(question: Question): void;
  /** That nobody does any more. */
  end(question: Question): void;
}

/** A request that may be followed. */
export interface Followed<T> {
  /**
   * Has `show` called with the answer, now and whenever it changes, until what
   * this returns is called. When there is none to show, `fail` is told why; the
   * request is still followed, unless the server refuses to.
   */
  subscribe(show: Show<T>, fail?: Fail): () => void;
}

/** A request, and those who want its answer. */
export class Question implements Followed<unknown> {
  readonly asked: Asked;
  readonly #follows: Follows;
  readonly #watchers = new Set<Watcher>();
  #told: Told | undefined;

  constructor(asked: Asked, follows: Follows) {
    this.asked = asked;
    this.#follows = follows;
  }

  subscribe(show: Show<unknown>, fail?: Fail): () => void {
    const watcher = { show, fail };
    this.#watchers.add(watcher);
    if (this.#watchers.size === 1) {
      this.#told = undefined;
      this.#follows.begin(this);
    } else if (this.#told !== undefined) {
      const told = this.#told;
      // As every other answer, after whoever subscribes is done.
      queueMicrotask(() => this.#watchers.has(watcher) && this.#told === told && tell(watcher, told));
    }
    return () => {
      if (this.#watchers.delete(watcher) && this.#watchers.size === 0) {
        this.#follows.end(this);
      }
    };
  }

  /** Tells everybody `answer`, which is of `moment`. */
  answered(answer: Answer, moment: Date): void {
    const { status } = answer;
    if (status < 200 || status > 299) {
      this.refused(new Refused(answer.body ?? `HTTP ${status}`, status));
      return;
    }
    let value: unknown;
    try {
      value = valueOf(answer);
    } catch {
      this.refused(new Refused("the answer is not the JSON that it says it is", status));
      return;
    }
    this.#tell({ value, info: { status, headers: new Headers(answer.headers), moment } });
  }

  /** Tells everybody `why` there is no answer. */
  refused(why: Refused): void {
    this.#tell(why);
  }

  #tell(told: Told): void {
    this.#told = told;
    for (const watcher of [...this.#watchers]) {
      // One that left meanwhile hears nothing more.
      if (this.#watchers.has(watcher)) {
        tell(watcher, told);
      }
    }
  }
}

/** Tells `watcher` what was `told`: what it throws is no other's to catch. */
function tell({ show, fail }: Watcher, told: Told): void {
  try {
    if (told instanceof Refused) {
      fail?.(told);
    } else {
      show(told.value, told.info);
    }
  } catch (thrown) {
    globalThis.reportError?.(thrown);
  }
}
