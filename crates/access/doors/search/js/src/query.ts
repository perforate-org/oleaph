/** What a search asks and what it finds, as the server has them in JSON. */

/** A document: a JSON object that names itself by its `id`. */
export type Document = { id: string | number };

export type Scalar = string | number | boolean | null;

/** A field to put the documents in order by. */
export type Sort = `${string}:${"asc" | "desc"}`;

/** What a search asks; every part of it may be left out. */
export interface Query {
  /** The words. Every document is found by none. */
  q?: string;
  /** The most documents to answer with: 20 unless given, and at most 100. */
  limit?: number;
  /** How many documents to pass over first. */
  offset?: number;
  /** A condition as after `WHERE` in SQL. Values from elsewhere go in with {@link filter}. */
  filter?: string;
  /** What to put the documents in order by instead of by how well they match. */
  sort?: readonly Sort[];
  /** Fields to count the values of, among all there is to find. */
  facets?: readonly string[];
  /** The most values of each to tell, the commonest first: 100 unless given. */
  facet_limit?: number;
  /** Fields to show with the words in them marked; `*` is every one with a text. */
  highlight?: readonly string[];
  /** Fields to show an excerpt of, around the words. */
  snippet?: readonly string[];
  /** The most characters of an excerpt: 160 unless given. */
  snippet_length?: number;
}

/**
 * Fields, by their path (`size.unit`), as HTML: escaped but for a `<mark>`
 * around each of the words. An array where the field has one.
 */
export type Shown = Readonly<Record<string, string | readonly string[]>>;

/** A document that was found. */
export interface Hit<D> {
  id: string;
  /** How well it matches, beside the others of the same answer; none in another order. */
  score?: number;
  /** The passage of it that matches best. */
  text: string;
  document: D;
  highlight?: Shown;
  snippet?: Shown;
}

/** The values of a field among all that a search found. */
export interface FacetCounts {
  /** The commonest first. */
  values: { value: Scalar; count: number }[];
  /** How many values there are. */
  distinct: number;
  /** The least and the greatest of the numbers. */
  min?: number;
  max?: number;
}

/** What a search found. */
export interface Results<D> {
  hits: Hit<D>[];
  /** How many documents there are to find. */
  total: number;
  facets?: Record<string, FacetCounts>;
}
