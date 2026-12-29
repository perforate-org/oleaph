// An app that checks its types needs those of the host too.
/// <reference path="./host.d.ts" />

/**
 * What a handler or a procedure reads and writes, and what it sends: the
 * imports of the `oleaph:db` world, typed by maps.
 *
 * A handler's `GET` and `HEAD` and a query only read: a write refuses.
 */

import * as callerHost from "oleaph:db/caller@0.1.0";
import * as channelsHost from "oleaph:db/channels@0.1.0";
import * as clockHost from "oleaph:db/clock@0.1.0";
import * as outcallsHost from "oleaph:db/outcalls@0.1.0";
import * as formatsHost from "oleaph:db/formats@0.1.0";
import * as keysHost from "oleaph:db/keys@0.1.0";
import * as sharedHost from "oleaph:db/shared@0.1.0";

import { type Bounds, type RangeOptions, readLimit, type TypedMap, type ValueLayout } from "@oleaph/data";
import { Reader, Writer } from "@oleaph/data/wire";
import { hosted } from "./build.ts";
import { isChanged, keptOf } from "./formats.ts";
import { items } from "./items.ts";
import { asking, Refused } from "./refused.ts";
import type { Said } from "./socket.ts";
import { type DaemonRequest, handled, type Message, type Request, type Timer } from "./outcalls.ts";

export { forCaller, gql, GraphError, sql } from "./gql.ts";
export * as graph from "./graph.ts";
export { bucket } from "./objects.ts";
export { type Refusal, Refused } from "./refused.ts";
export { type Hit, search, type SearchOptions } from "./search.ts";

const callers = hosted(callerHost);
const channels = hosted(channelsHost);
const clock = hosted(clockHost);
const formats = hosted(formatsHost);
const outcalls = hosted(outcallsHost);
const own = hosted(keysHost);
const granted = hosted(sharedHost);

/** The most entries one read answers: the host counts them in 32 bits. */
const MOST_ENTRIES = 2 ** 32 - 1;

/** Keys outside the app's area, which its space grants it. */
export class Shared<K, V> {
  readonly map: TypedMap<K, V>;

  constructor(map: TypedMap<K, V>) {
    this.map = map;
  }
}

/** `map`, among the keys the space grants the app. */
export function shared<K, V>(map: TypedMap<K, V>): Shared<K, V> {
  return new Shared(map);
}

/** A map in the app's area, or one the space grants it. */
export type Placed<K, V> = TypedMap<K, V> | Shared<K, V>;

/** The format the app is to write: each call has an instance of its own. */
let writing: number | undefined;

/** The number of the format that the app is to write. */
function asked(): number {
  writing ??= asking(() => formats.writing()) ?? Infinity;
  return writing;
}

/** Where a map lies, and how it keeps its values there. */
function place<K, V>(placed: Placed<K, V>): [TypedMap<K, V>, typeof own, ValueLayout<V>] {
  if (placed instanceof Shared) {
    // Others write these keys too, clients and Redis among them, and their
    // values say no format.
    return [placed.map, granted, placed.map.value];
  }
  return [placed, own, keptOf(placed, asked)];
}

/**
 * Who made a call. A `daemon` is the program of a daemon of the same space,
 * which `oleaph daemon --app` lets call the app.
 */
export type Caller =
  | { kind: "anonymous" }
  | { kind: "principal"; principal: Uint8Array }
  | { kind: "daemon"; daemon: string }
  | { kind: "shard" };

/** The value `key` of `map` holds. */
export function get<K, V>(map: Placed<K, V>, key: K): V | undefined {
  const [typed, keys, kept] = place(map);
  const held = asking(() => keys.get(typed.key(key)));
  return held === undefined ? undefined : kept.fromBytes(held);
}

/** How `put` writes. */
export interface PutOptions {
  /** How long the value lives, in milliseconds. Without it, the value lasts. */
  expiresIn?: number;
}

/**
 * Sets `key` of `map` to `value`: the value it held.
 *
 * ```ts
 * db.put(sessions, id, user, { expiresIn: 30 * 60_000 }); // half an hour
 * ```
 *
 * Once a value expires, its key holds nothing, and the database frees what it
 * took. A later `put` without `expiresIn` has it last, and `add` leaves it its
 * end.
 */
export function put<K, V>(map: Placed<K, V>, key: K, value: V, { expiresIn }: PutOptions = {}): V | undefined {
  const [typed, keys, kept] = place(map);
  const [name, bytes] = [typed.key(key), kept.toBytes(value)];
  const lives = expiresIn === undefined ? undefined : milliseconds(expiresIn);
  const held = asking(() => (lives === undefined ? keys.put(name, bytes) : keys.putExpiring(name, bytes, lives)));
  return held === undefined ? undefined : kept.fromBytes(held);
}

/**
 * The values that `keys` of `map` hold, in the order of `keys`. It takes much
 * less time than a {@link get} for each.
 */
export function getMany<K, V>(map: Placed<K, V>, keys: Iterable<K>): Array<V | undefined> {
  const [typed, held, kept] = place(map);
  const asked = new Writer();
  items(keys).forEach((key) => typed.putKey(key, asked));
  const packed = new Reader(asking(() => held.getPacked(asked.frame)));
  const values: Array<V | undefined> = [];
  while (packed.more) {
    values.push(packed.byte() === 0 ? undefined : kept.fromBytes(packed.bytes()));
  }
  return values;
}

/**
 * Sets each key of `map` that `entries` name to its value: what they held is
 * not told. It takes much less time than a {@link put} for each.
 *
 * ```ts
 * db.putMany(users, [["ann", ann], ["bob", bob]]);
 * ```
 */
export function putMany<K, V>(
  map: Placed<K, V>,
  entries: Iterable<readonly [K, V]>,
  { expiresIn }: PutOptions = {},
): void {
  const [typed, keys, kept] = place(map);
  const packed = new Writer();
  items(entries).forEach(([key, value]) => typed.putEntry(key, kept.toBytes(value), packed));
  const lives = expiresIn === undefined ? undefined : milliseconds(expiresIn);
  asking(() => keys.putPacked(packed.frame, lives));
}

/** `length` in whole milliseconds, no shorter than it is. */
function milliseconds(length: number): bigint {
  if (!(length >= 0 && length <= Number.MAX_SAFE_INTEGER)) {
    throw new RangeError(`expiresIn is ${length}, not a number of milliseconds`);
  }
  return BigInt(Math.ceil(length));
}

/** Deletes `key` of `map`: the value it held. */
function remove<K, V>(map: Placed<K, V>, key: K): V | undefined {
  const [typed, keys, kept] = place(map);
  const held = asking(() => keys.take(typed.key(key)));
  return held === undefined ? undefined : kept.fromBytes(held);
}

export { remove as delete };

/** Adds `by` to the counter `key` of `map`: the sum. */
export function add<K>(map: Placed<K, bigint>, key: K, by: bigint): bigint {
  const [typed, keys] = place(map);
  if (keys === own && isChanged(typed)) {
    // The host adds to an integer that says no format.
    throw new Refused("not-an-integer");
  }
  // The host reads the 64 bits back as signed.
  return asking(() => keys.add(typed.key(key), BigInt.asUintN(64, by)));
}

/**
 * The entries of `map` that `options` ask for, in key order:
 *
 * ```ts
 * db.range(scores, { prefix: ["alice"], reverse: true, limit: 10 }); // the last ten
 * ```
 */
export function range<K, V>(map: Placed<K, V>, options: RangeOptions<K> = {}): Array<[K, V]> {
  const [typed, keys, kept] = place(map);
  const limit = Math.min(readLimit(options) ?? MOST_ENTRIES, MOST_ENTRIES);
  const span = typed.span(options);
  if (span === undefined) {
    return [];
  }
  const order = options.reverse ? "descending" : "ascending";
  return typed.readEntries(asking(() => keys.entriesPacked(span.start, span.end, limit, order)), kept);
}

/** The entry of `map` whose key is the first, if it has any. */
export function first<K, V>(map: Placed<K, V>): [K, V] | undefined {
  return range(map, { limit: 1 })[0];
}

/** The entry of `map` whose key is the last, if it has any. */
export function last<K, V>(map: Placed<K, V>): [K, V] | undefined {
  return range(map, { reverse: true, limit: 1 })[0];
}

/** `entry` of `map`, once it is deleted. */
function popped<K, V>(map: Placed<K, V>, entry: [K, V] | undefined): [K, V] | undefined {
  if (entry !== undefined) {
    remove(map, entry[0]);
  }
  return entry;
}

/** Deletes the entry of `map` whose key is the first: what it was, if there was any. */
export function popFirst<K, V>(map: Placed<K, V>): [K, V] | undefined {
  return popped(map, first(map));
}

/** Deletes the entry of `map` whose key is the last: what it was, if there was any. */
export function popLast<K, V>(map: Placed<K, V>): [K, V] | undefined {
  return popped(map, last(map));
}

/**
 * Deletes the entries of `map` that `options` ask for, the first `limit` in key
 * order, or all: how many there were.
 *
 * ```ts
 * db.deleteRange(messages, { prefix: [room] }); // all of a room
 * ```
 */
export function deleteRange<K, V>(
  map: Placed<K, V>,
  options: Bounds<K> & { readonly limit?: number } = {} as Bounds<K>,
): number {
  const [typed, keys] = place(map);
  const limit = Math.min(readLimit(options) ?? MOST_ENTRIES, MOST_ENTRIES);
  const span = typed.span(options);
  return span === undefined ? 0 : asking(() => keys.removeEntries(span.start, span.end, limit));
}

/** The moment the call runs at, in milliseconds since the Unix epoch. */
export function now(): bigint {
  return clock.now();
}

/** Who made the call. */
export function caller(): Caller {
  const said = callers.get();
  switch (said.tag) {
    case "principal":
      return { kind: "principal", principal: said.val };
    case "shard":
      return { kind: "shard" };
    default: {
      const daemon = callers.daemon();
      return daemon === undefined ? { kind: "anonymous" } : { kind: "daemon", daemon };
    }
  }
}

/** Sends `request` once the call applies: its answer goes to its handler. */
export function callOut(request: Request): void {
  asking(() =>
    outcalls.send({
      ...handled(request),
      method: request.method,
      url: request.url,
      headers: request.headers ?? [],
      body: request.body ?? new Uint8Array(),
      limit: request.limit,
    }),
  );
}

/** The most bytes a daemon's program may answer, unless the request says less. */
const LARGEST_ANSWER = 1 << 20;

/**
 * Asks `request` of the program of `daemon` once the call applies:
 *
 * ```ts
 * db.callDaemon("support-bot", { method: "post", path: "/digest", body, handler: "digested" });
 * ```
 *
 * The program gets it as an HTTP request, also when it runs only later, up to
 * four days, and its response goes to the handler (see `answer`), if there is one. What it
 * stores in the space as it handles the request, it stores once, however often
 * it starts over.
 */
export function callDaemon(daemon: string, request: DaemonRequest): void {
  const asked = {
    ...handled(request),
    method: request.method ?? "get",
    url: request.path,
    headers: request.headers ?? [],
    body: request.body ?? new Uint8Array(),
    limit: request.limit ?? LARGEST_ANSWER,
  };
  const within = request.within === undefined ? undefined : BigInt(Math.ceil(request.within));
  asking(() => outcalls.callDaemon(daemon, asked, within));
}

/** Sends `message` once the call applies: its reply goes to its handler. */
export function sendMessage(message: Message): void {
  asking(() =>
    outcalls.sendMessage({
      ...handled(message),
      app: message.app,
      procedure: message.procedure,
      keys: message.keys ?? [],
      args: message.args ?? [],
    }),
  );
}

/** Sets `timer` once the call applies. */
export function schedule(timer: Timer): void {
  asking(() => outcalls.schedule({ ...handled(timer), at: timer.at }));
}

/**
 * Publishes `message` on the app's `channel` once the call applies: each
 * WebSocket that listens on it then gets it, at most once (see `sockets`).
 * What must not be lost is written too, and read again.
 */
export function publish(channel: string, message: Said): void {
  asking(() =>
    channels.publish(
      channel,
      typeof message === "string" ? { tag: "text", val: message } : { tag: "binary", val: message },
    ),
  );
}
