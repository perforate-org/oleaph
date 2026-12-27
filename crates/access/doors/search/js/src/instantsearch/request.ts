/** What InstantSearch asks, as searches of Oleaph Search. */

import { type FilterValue, fieldAt, literal } from "../filter.ts";
import type { Query, Sort } from "../query.ts";

/** Conditions that all hold; of a list in it, one does. */
export type FilterList = string | readonly (string | readonly string[])[];

/** The parameters that are heeded. */
export interface SearchParams {
  query?: string;
  page?: number;
  hitsPerPage?: number;
  filters?: string;
  facetFilters?: FilterList;
  numericFilters?: FilterList;
  facets?: string | readonly string[];
  maxValuesPerFacet?: number;
  attributesToHighlight?: readonly string[];
  attributesToSnippet?: readonly string[];
  highlightPreTag?: string;
  highlightPostTag?: string;
  facetQuery?: string;
  maxFacetHits?: number;
}

export interface SearchRequest {
  type?: "default" | "facet";
  indexName: string;
  /** The field to look for values of, where that is what is asked. */
  facet?: string;
  params?: SearchParams;
}

type IndexSearch = Query & { index: string };

/** How many hits a page has unless said. */
export const PAGE = 20;

/** The most values of a field the server tells. */
const MOST_VALUES = 1000;

/** The most characters of an excerpt. */
const LONGEST = 1000;

/** About how many characters a word takes with the space after it. */
const WORD = 6;

/** What would change what is found, and cannot be asked. */
const UNKNOWN = [
  "tagFilters",
  "aroundLatLng",
  "aroundLatLngViaIP",
  "insideBoundingBox",
  "insidePolygon",
  "distinct",
];

/** The search that finds what `request` asks for. */
export function searchFor({ indexName, params = {} }: SearchRequest): IndexSearch {
  const facets = [params.facets ?? []].flat();
  if (facets.includes("*")) {
    throw new TypeError("name the facets: Oleaph Search does not count every field's");
  }
  const { hitsPerPage = PAGE, page = 0, maxValuesPerFacet } = params;
  const snippets = (params.attributesToSnippet ?? []).map(snippetOf);
  const longest = Math.max(0, ...snippets.map(({ words }) => words)) * WORD;
  return {
    ...searchOf(indexName, params),
    limit: hitsPerPage,
    offset: page * hitsPerPage,
    facets,
    ...(maxValuesPerFacet === undefined ? {} : { facet_limit: maxValuesPerFacet }),
    highlight: hitsPerPage === 0 ? [] : (params.attributesToHighlight ?? ["*"]),
    snippet: snippets.map(({ field }) => field),
    ...(longest === 0 ? {} : { snippet_length: Math.min(longest, LONGEST) }),
  };
}

/** The search that counts the values `request` looks among. */
export function searchForValues({ indexName, facet, params = {} }: SearchRequest): IndexSearch {
  if (facet === undefined) {
    throw new TypeError("values are looked for in a facet");
  }
  return { ...searchOf(indexName, params), limit: 0, facets: [facet], facet_limit: MOST_VALUES };
}

/** What a request of either kind narrows its search by. */
function searchOf(indexName: string, params: SearchParams): IndexSearch {
  const asked: Record<string, unknown> = { ...params };
  const unknown = UNKNOWN.find((name) => ![undefined, false, ""].includes(asked[name] as string));
  if (unknown !== undefined) {
    throw new TypeError(`Oleaph Search has no ${unknown}`);
  }
  const conditions = [
    ...(params.filters ? [`(${params.filters})`] : []),
    ...conditionsOf(params.facetFilters, facetCondition),
    ...conditionsOf(params.numericFilters, numericCondition),
  ];
  const [index = "", ...order] = indexName.split(/:(.*)/s).filter((part) => part !== "");
  return {
    index,
    q: params.query ?? "",
    ...(order[0] === undefined ? {} : { sort: order[0].split(",") as Sort[] }),
    ...(conditions.length === 0 ? {} : { filter: conditions.join(" AND ") }),
  };
}

function conditionsOf(list: FilterList | undefined, read: (text: string) => string): string[] {
  const all = typeof list === "string" ? [list] : (list ?? []);
  return all
    .map((one) => (typeof one === "string" ? [one] : one))
    .filter((either) => either.length > 0)
    .map((either) => `(${either.map(read).join(" OR ")})`);
}

/** `brand:foo`, or `brand:-foo` for what is not that. */
function facetCondition(text: string): string {
  const [, field, not, value] = /^([^:]+):(-?)(.*)$/s.exec(text) ?? [];
  if (field === undefined || value === undefined) {
    throw new TypeError(`a facet filter is as brand:foo, not ${text}`);
  }
  // A value that starts with a hyphen has a backslash before it.
  const is = valuesOf(value.replace(/^\\-/, "-")).map(literal);
  return `${not === "" ? "" : "NOT "}${fieldAt(field)} IN (${is.join(", ")})`;
}

/** The values InstantSearch may mean by `text`: it has them all as text. */
function valuesOf(text: string): FilterValue[] {
  if (text === "true" || text === "false") {
    return [text, text === "true"];
  }
  // What a number is written as; `1.0` and `007` are none's.
  const number = Number(text);
  return Number.isFinite(number) && String(number) === text ? [text, number] : [text];
}

/** `price<=5`, or `price:5 TO 10`. */
function numericCondition(text: string): string {
  const [, field = "", compare, value] = /^(.+?)\s*(<=|>=|!=|<|>|=)\s*(\S+)$/s.exec(text) ?? [];
  if (compare !== undefined) {
    return `${fieldAt(field)} ${compare} ${literal(Number(value))}`;
  }
  const [, within, least, most] = /^(.+?)\s*:\s*(\S+)\s+TO\s+(\S+)$/s.exec(text) ?? [];
  if (within === undefined) {
    throw new TypeError(`a numeric filter is as price<=5 or price:5 TO 10, not ${text}`);
  }
  return `${fieldAt(within)} BETWEEN ${literal(Number(least))} AND ${literal(Number(most))}`;
}

/** `description:20` is an excerpt of so many words, 10 unless said. */
function snippetOf(text: string): { field: string; words: number } {
  const [, field = text, words = "10"] = /^(.*):(\d+)$/s.exec(text) ?? [];
  return { field, words: Number(words) };
}
