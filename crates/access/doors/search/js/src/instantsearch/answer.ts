/** What Oleaph Search finds, as InstantSearch takes it. */

import type { Document, FacetCounts, Hit, Results, Scalar, Shown } from "../query.ts";
import { PAGE, type SearchParams, type SearchRequest } from "./request.ts";

/** A text with the words in it marked. */
export interface ShownText {
  value: string;
  matchLevel: "none" | "full";
  matchedWords: string[];
}

/** By the names of fields, one in another as in the document. */
export type ShownFields = { [name: string]: ShownFields | ShownText | ShownText[] };

/** What a search found. */
export interface SearchAnswer {
  index: string;
  hits: Record<string, unknown>[];
  nbHits: number;
  page: number;
  nbPages: number;
  hitsPerPage: number;
  facets: Record<string, Record<string, number>>;
  facets_stats: Record<string, { min: number; max: number }>;
  exhaustiveFacetsCount: boolean;
  exhaustiveNbHits: boolean;
  query: string;
  params: string;
  processingTimeMS: number;
}

/** What values of a field there are. */
export interface FoundValues {
  facetHits: { value: string; highlighted: string; count: number }[];
  exhaustiveFacetsCount: boolean;
  processingTimeMS: number;
}

/** How far into what it found a search may be asked for. */
const DEEPEST = 10_000;

export function answerTo(
  { indexName, params = {} }: SearchRequest,
  { hits, total, facets = {} }: Results<Document & Record<string, unknown>>,
  took: number,
): SearchAnswer {
  const { hitsPerPage = PAGE, page = 0, query = "" } = params;
  const pages = Math.min(Math.ceil(total / hitsPerPage), Math.floor(DEEPEST / hitsPerPage));
  const counts = Object.entries(facets);
  return {
    index: indexName,
    hits: hits.map((hit) => hitOf(hit, params)),
    nbHits: total,
    page,
    nbPages: hitsPerPage === 0 ? 0 : pages,
    hitsPerPage,
    facets: Object.fromEntries(counts.map(([field, { values }]) => [field, countsOf(values)])),
    facets_stats: Object.fromEntries(counts.flatMap(([field, facet]) => statsOf(field, facet))),
    exhaustiveFacetsCount: true,
    exhaustiveNbHits: true,
    query,
    params: "",
    processingTimeMS: took,
  };
}

function countsOf(values: FacetCounts["values"]): Record<string, number> {
  return Object.fromEntries(values.map(({ value, count }) => [String(value), count]));
}

function statsOf(field: string, { min, max }: FacetCounts): [string, { min: number; max: number }][] {
  return min === undefined || max === undefined ? [] : [[field, { min, max }]];
}

function hitOf(
  hit: Hit<Document & Record<string, unknown>>,
  params: SearchParams,
): Record<string, unknown> {
  return {
    ...hit.document,
    objectID: hit.id,
    _highlightResult: shownOf(hit.highlight, params),
    _snippetResult: shownOf(hit.snippet, params),
  };
}

/** `shown`, whose fields are by their paths, one in another. */
function shownOf(shown: Shown = {}, params: SearchParams): ShownFields {
  // What has no prototype takes a field of any name, `__proto__` too.
  const fields: ShownFields = Object.create(null);
  for (const [path, html] of Object.entries(shown)) {
    const names = path.split(".");
    const last = names.pop() ?? "";
    let within = fields;
    for (const name of names) {
      within[name] ??= Object.create(null) as ShownFields;
      within = within[name] as ShownFields;
    }
    within[last] =
      typeof html === "string" ? textOf(html, params) : html.map((one) => textOf(one, params));
  }
  return fields;
}

/** What the server escapes; the ampersand last, for it is in all of them. */
const ESCAPED = [
  ["&lt;", "<"],
  ["&gt;", ">"],
  ["&quot;", '"'],
  ["&#39;", "'"],
  ["&amp;", "&"],
] as const;

/**
 * `html` as Algolia answers it: text, not HTML, with the tags asked for in it.
 * InstantSearch's are no HTML either, and it draws what is between as text.
 */
function textOf(html: string, params: SearchParams): ShownText {
  const { highlightPreTag = "<em>", highlightPostTag = "</em>" } = params;
  const plain = (text: string): string =>
    ESCAPED.reduce((left, [escaped, char]) => left.replaceAll(escaped, char), text);
  const words = Array.from(html.matchAll(/<mark>(.*?)<\/mark>/gs), ([, word = ""]) => plain(word));
  const marks = html.split(/(<\/?mark>)/).map((part) => {
    if (part === "<mark>") {
      return highlightPreTag;
    }
    return part === "</mark>" ? highlightPostTag : plain(part);
  });
  return {
    value: marks.join(""),
    matchLevel: words.length === 0 ? "none" : "full",
    matchedWords: [...new Set(words.map((word) => word.toLowerCase()))],
  };
}

/** The values that what was typed is in, the commonest first. */
export function valuesFor(
  { facet = "", params = {} }: SearchRequest,
  { facets = {} }: Results<unknown>,
  took: number,
): FoundValues {
  const { facetQuery = "", maxFacetHits = 10 } = params;
  const { values, distinct } = facets[facet] ?? { values: [], distinct: 0 };
  const found = values.flatMap(({ value, count }) => {
    const highlighted = markedIn(value, facetQuery.trim(), params);
    return highlighted === undefined ? [] : [{ value: String(value), highlighted, count }];
  });
  return {
    facetHits: found.slice(0, maxFacetHits),
    exhaustiveFacetsCount: values.length === distinct,
    processingTimeMS: took,
  };
}

/** `value` with what was `typed` marked in it, if it is there. */
function markedIn(value: Scalar, typed: string, params: SearchParams): string | undefined {
  const { highlightPreTag = "<em>", highlightPostTag = "</em>" } = params;
  const text = String(value);
  if (typed === "") {
    return text;
  }
  const pattern = typed.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");
  const match = new RegExp(pattern, "iu").exec(text);
  if (match === null) {
    return undefined;
  }
  const end = match.index + match[0].length;
  const marked = `${highlightPreTag}${match[0]}${highlightPostTag}`;
  return `${text.slice(0, match.index)}${marked}${text.slice(end)}`;
}
