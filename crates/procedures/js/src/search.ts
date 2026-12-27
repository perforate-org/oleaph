/// <reference path="./host.d.ts" />

/** Search of what the app's maps hold. */

import * as searchHost from "oleaph:db/search@0.1.0";

import { type Bounds, readLimit, type TypedMap } from "@oleaph/data";
import { hosted } from "./build.ts";
import { asking } from "./refused.ts";

const host = hosted(searchHost);

/** The most hits one search answers. */
const MOST_HITS = 100;

/** Which keys to search the values of, and how many hits to answer at most. */
export type SearchOptions<K> = Bounds<K> & { readonly limit?: number };

/** A passage of a value that a search found. */
export interface Hit<K> {
  /** The key of the value. */
  key: K;
  /** Which of the value's passages it is, from 0. */
  passage: number;
  text: string;
  /** How well it matched, the higher the better: of use only beside those of the same search. */
  score: bigint;
}

/**
 * The best passages for `query` of the values of `map` at the keys `options`
 * ask for, best first and one of each value, at most 100:
 *
 * ```ts
 * db.search(notes, "green tea", { prefix: [account], limit: 20 });
 * ```
 *
 * What other keys hold, of the map or beside it, tells in nothing it answers.
 * The index follows the map a moment behind: where what is no longer so must
 * not show, get the keys it finds.
 *
 * Refuses with `unindexed` where there is no index to search (the namespace is
 * not searchable, or has Byzantine fault tolerant shards, or the call reaches
 * for more than one shard), and with `writing` in a call that may write.
 */
export function search<K, V>(
  map: TypedMap<K, V>,
  query: string,
  options: SearchOptions<K> = {},
): Array<Hit<K>> {
  const limit = Math.min(readLimit(options) ?? MOST_HITS, MOST_HITS);
  const span = map.span(options);
  if (span === undefined) {
    return [];
  }
  const hits = asking(() => host.find(query, span.start, span.end, limit));
  return hits.map(({ key, passage, text, score }) => ({ key: map.readKey(key), passage, text, score }));
}
