/** Oleaph Search's client: documents go into indexes and are searched for. */

export { type Kept, Search, type SearchOptions, SearchIndex } from "./client.ts";
export { SearchError } from "./error.ts";
export { type FilterValue, filter } from "./filter.ts";
export { type KeyLimits, type KeyTerms, type MadeKey, type Right, SearchKeys, narrowKey } from "./key.ts";
export type { Document, FacetCounts, Hit, Query, Results, Scalar, Shown, Sort } from "./query.ts";
