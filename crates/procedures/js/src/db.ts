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
import * as keysHost from "oleaph:db/keys@0.1.0";
import * as sharedHost from "oleaph:db/shared@0.1.0";

import { type RangeOptions, readLimit, type TypedMap } from "@oleaph/data";
import { hosted } from "./build.ts";
import type { Said } from "./socket.ts";
import { handled, type Message, type Request, type Timer } from "./outcalls.ts";

export { gql, GraphError, sql } from "./gql.ts";
export * as graph from "./graph.ts";

const callers = hosted(callerHost);
const channels = hosted(channelsHost);
const clock = hosted(clockHost);
const outcalls = hosted(outcallsHost);
const own = hosted(keysHost);
const granted = hosted(sharedHost);

/** Why the host refused a read or a write. */
export type Refusal = "undeclared" | "read-only" | "not-an-integer" | "overflow" | "misnamed";

/** A read or a write the host refused. */
export class Refused extends Error {
  readonly refusal: Refusal;

  constructor(refusal: Refusal) {
    super(`refused: ${refusal}`);
    this.name = "Refused";
    this.refusal = refusal;
  }
}

/** The host's refusal `error` carries, thrown as a `Refused`. */
function refused(error: unknown): never {
  const payload =
    typeof error === "object" && error !== null && "payload" in error ? error.payload : error;
  if (typeof payload === "string") {
    throw new Refused(payload as Refusal);
  }
  throw error;
}

function asking<T>(ask: () => T): T {
  try {
    return ask();
  } catch (error) {
    return refused(error);
  }
}

/** The most entries one read answers: the host counts them in 32 bits. */
const MOST_ENTRIES = 2 ** 32 - 1;

/** Keys outside the app's space, which its namespace grants it. */
export class Shared<K, V> {
  readonly map: TypedMap<K, V>;

  constructor(map: TypedMap<K, V>) {
    this.map = map;
  }
}

/** `map`, among the keys the namespace grants the app. */
export function shared<K, V>(map: TypedMap<K, V>): Shared<K, V> {
  return new Shared(map);
}

/** A map in the app's space, or one the namespace grants it. */
export type Placed<K, V> = TypedMap<K, V> | Shared<K, V>;

function place<K, V>(placed: Placed<K, V>): [TypedMap<K, V>, typeof own] {
  return placed instanceof Shared ? [placed.map, granted] : [placed, own];
}

/** Who made a call. */
export type Caller =
  | { kind: "anonymous" }
  | { kind: "principal"; principal: Uint8Array }
  | { kind: "shard" };

/** The value `key` of `map` holds. */
export function get<K, V>(map: Placed<K, V>, key: K): V | undefined {
  const [typed, keys] = place(map);
  const held = asking(() => keys.get(typed.key(key)));
  return held === undefined ? undefined : typed.value.fromBytes(held);
}

/** Sets `key` of `map` to `value`: the value it held. */
export function put<K, V>(map: Placed<K, V>, key: K, value: V): V | undefined {
  const [typed, keys] = place(map);
  const held = asking(() => keys.put(typed.key(key), typed.value.toBytes(value)));
  return held === undefined ? undefined : typed.value.fromBytes(held);
}

/** Deletes `key` of `map`: the value it held. */
function remove<K, V>(map: Placed<K, V>, key: K): V | undefined {
  const [typed, keys] = place(map);
  const held = asking(() => keys.take(typed.key(key)));
  return held === undefined ? undefined : typed.value.fromBytes(held);
}

export { remove as delete };

/** Adds `by` to the counter `key` of `map`: the sum. */
export function add<K>(map: Placed<K, bigint>, key: K, by: bigint): bigint {
  const [typed, keys] = place(map);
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
  const [typed, keys] = place(map);
  const limit = Math.min(readLimit(options) ?? MOST_ENTRIES, MOST_ENTRIES);
  const span = typed.span(options);
  if (span === undefined) {
    return [];
  }
  const { start, end } = span;
  const entries = asking(() =>
    options.reverse ? keys.entriesBack(start, end, limit) : keys.entries(start, end, limit),
  );
  return entries.map(([key, value]) => [typed.readKey(key), typed.value.fromBytes(value)]);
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
    default:
      return { kind: "anonymous" };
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
