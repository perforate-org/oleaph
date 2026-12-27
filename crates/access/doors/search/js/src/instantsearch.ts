/**
 * What connects InstantSearch's widgets, for JavaScript, React, Vue and the
 * rest, to Oleaph Search:
 *
 * ```ts
 * const searchClient = instantSearchClient("https://search.example.com", { key });
 * instantsearch({ indexName: "goods", searchClient });
 * ```
 *
 * An index named with orders, `goods:price:asc`, is that index in that order:
 * so are the items of `sortBy` named. `filters` is a filter of Oleaph Search.
 */

import { Search, type SearchOptions } from "./client.ts";
import type { Document, Results } from "./query.ts";
import { type FoundValues, type SearchAnswer, answerTo, valuesFor } from "./instantsearch/answer.ts";
import { type SearchRequest, searchFor, searchForValues } from "./instantsearch/request.ts";

export type { FoundValues, SearchAnswer, ShownText } from "./instantsearch/answer.ts";
export type { FilterList, SearchParams, SearchRequest } from "./instantsearch/request.ts";

type Found = Document & Record<string, unknown>;

/** What InstantSearch takes for its `searchClient`. */
export interface InstantSearchClient {
  // InstantSearch gives its parameters, and takes its answers, by types of
  // Algolia's client, which hold much that nobody asks this server; its own are above.
  search(requests: readonly any[]): Promise<{ results: any[] }>;
}

/** InstantSearch's client for the server at `url`. */
export function instantSearchClient(
  url: string | URL,
  options: SearchOptions = {},
): InstantSearchClient {
  const server = new Search(url, options);
  return {
    async search(requests: readonly SearchRequest[]) {
      const start = performance.now();
      const searches = requests.map((request) =>
        request.type === "facet" ? searchForValues(request) : searchFor(request),
      );
      const found = await server.search<Found>(searches);
      const took = Math.round(performance.now() - start);
      const answer = (request: SearchRequest, results: Results<Found>): SearchAnswer | FoundValues =>
        request.type === "facet"
          ? valuesFor(request, results, took)
          : answerTo(request, results, took);
      const both = requests.flatMap((request, at) => {
        const results = found[at];
        return results === undefined ? [] : [answer(request, results)];
      });
      return { results: both };
    },
  };
}
