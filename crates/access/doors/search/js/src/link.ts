import { SearchError } from "./error.ts";

/** How a server is reached. */
export class Link {
  readonly #url: string;
  readonly #key: string | undefined;
  readonly #fetch: typeof fetch;

  constructor(url: string | URL, key: string | undefined, by: typeof fetch) {
    this.#url = String(url).replace(/\/+$/, "");
    this.#key = key;
    this.#fetch = by;
  }

  /** What the server answers, whose shape the caller knows. */
  async ask<Answer>(method: string, path: readonly string[], body?: unknown): Promise<Answer> {
    const response = await this.send(method, path, body);
    if (!response.ok) {
      throw await SearchError.of(response);
    }
    const text = await response.text();
    return (text === "" ? undefined : JSON.parse(text)) as Answer;
  }

  /** The server's answer, whatever it is. */
  async send(method: string, path: readonly string[], body?: unknown): Promise<Response> {
    const headers = new Headers();
    if (this.#key !== undefined) {
      headers.set("authorization", `Bearer ${this.#key}`);
    }
    const init: RequestInit = { method, headers };
    if (body !== undefined) {
      headers.set("content-type", "application/json");
      init.body = JSON.stringify(body);
    }
    // Called alone: a browser's `fetch` is no method of anything else.
    const by = this.#fetch;
    return by(`${this.#url}/${path.map(encodeURIComponent).join("/")}`, init);
  }
}
