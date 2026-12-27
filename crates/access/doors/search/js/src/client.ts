import { SearchError } from "./error.ts";
import { SearchKeys } from "./key.ts";
import { Link } from "./link.ts";
import type { Document, Query, Results } from "./query.ts";

/** How to reach a server. */
export interface SearchOptions {
  /** The key to show it, where it asks for one. */
  key?: string;
  /** What to ask with instead of the global `fetch`. */
  fetch?: typeof fetch;
}

/**
 * Whether searches find a change already. Both are kept: `stored` is found a
 * little later.
 */
export type Kept = "searchable" | "stored";

/**
 * A server of Oleaph Search:
 *
 * ```ts
 * const goods = new Search("http://127.0.0.1:7700").index<Good>("goods");
 * await goods.put([{ id: 1, name: "linen shirt", price: 9800 }]);
 * const { hits } = await goods.search({ q: "shirt", filter: "price < 10000" });
 * ```
 */
export class Search {
  readonly #link: Link;
  /** The server's keys. */
  readonly keys: SearchKeys;

  constructor(url: string | URL, options: SearchOptions = {}) {
    this.#link = new Link(url, options.key, options.fetch ?? fetch);
    this.keys = new SearchKeys(this.#link);
  }

  /** The index called `name`; it is made when its first document is put. */
  index<D extends Document = Document & Record<string, unknown>>(name: string): SearchIndex<D> {
    return new SearchIndex(this.#link, name);
  }

  /** The names of the indexes there are. */
  async indexes(): Promise<string[]> {
    const { indexes } = await this.#link.ask<{ indexes: { name: string }[] }>("GET", ["indexes"]);
    return indexes.map(({ name }) => name);
  }

  /** What each of `searches` finds, asked all at once: 50 at most. */
  async search<D extends Document = Document & Record<string, unknown>>(
    searches: readonly (Query & { index: string })[],
  ): Promise<Results<D>[]> {
    const { results } = await this.#link.ask<{ results: Results<D>[] }>("POST", ["search"], {
      searches,
    });
    return results;
  }
}

/** An index and its documents. */
export class SearchIndex<D extends Document> {
  readonly #link: Link;
  readonly name: string;

  constructor(link: Link, name: string) {
    this.#link = link;
    this.name = name;
  }

  async search(query: Query = {}): Promise<Results<D>> {
    return this.#link.ask("POST", this.#path("search"), query);
  }

  /**
   * Puts `documents`, each in the place of the one that had its `id`: all of
   * them or, if it throws, none.
   */
  async put(documents: readonly D[]): Promise<Kept> {
    return this.#change("POST", this.#path("documents"), documents);
  }

  /** The document called `id`, if there is one. */
  async get(id: D["id"]): Promise<D | undefined> {
    const response = await this.#link.send("GET", this.#path("documents", String(id)));
    if (response.ok) {
      return (await response.json()) as D;
    }
    const error = await SearchError.of(response);
    if (error.status === 404) {
      return undefined;
    }
    throw error;
  }

  /** Removes the documents called `ids`, those of them that there are. */
  async delete(ids: readonly D["id"][]): Promise<Kept> {
    return this.#change("POST", this.#path("documents", "delete"), { ids });
  }

  /** Removes the index with all its documents. */
  async drop(): Promise<Kept> {
    return this.#change("DELETE", this.#path());
  }

  #path(...rest: string[]): string[] {
    return ["indexes", this.name, ...rest];
  }

  async #change(method: string, path: string[], body?: unknown): Promise<Kept> {
    const response = await this.#link.send(method, path, body);
    if (!response.ok) {
      throw await SearchError.of(response);
    }
    await response.body?.cancel();
    return response.status === 202 ? "stored" : "searchable";
  }
}
