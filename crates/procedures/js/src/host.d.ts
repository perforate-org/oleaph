// The imports of the `oleaph:db` world, as ComponentizeJS gives them to
// JS: `list<u8>` is a `Uint8Array`, 64-bit integers are `bigint`s, an
// `option` is a value or `undefined`, and a `result`'s error is thrown.

declare module "oleaph:db/keys@0.1.0" {
  export type Order = "ascending" | "descending";
  export function get(key: Uint8Array): Uint8Array | undefined;
  export function put(key: Uint8Array, value: Uint8Array): Uint8Array | undefined;
  export function putExpiring(key: Uint8Array, value: Uint8Array, expiresIn: bigint): Uint8Array | undefined;
  export function take(key: Uint8Array): Uint8Array | undefined;
  export function add(key: Uint8Array, by: bigint): bigint;
  export function entries(
    start: Uint8Array,
    end: Uint8Array | undefined,
    limit: number,
  ): Array<[Uint8Array, Uint8Array]>;
  export function entriesBack(
    start: Uint8Array,
    end: Uint8Array | undefined,
    limit: number,
  ): Array<[Uint8Array, Uint8Array]>;
  export function removeEntries(start: Uint8Array, end: Uint8Array | undefined, limit: number): number;
  export function entriesPacked(
    start: Uint8Array,
    end: Uint8Array | undefined,
    limit: number,
    order: Order,
  ): Uint8Array;
  export function getPacked(keys: Uint8Array): Uint8Array;
  export function putPacked(entries: Uint8Array, expiresIn: bigint | undefined): void;
}

declare module "oleaph:db/shared@0.1.0" {
  import type { Order } from "oleaph:db/keys@0.1.0";
  export function get(key: Uint8Array): Uint8Array | undefined;
  export function put(key: Uint8Array, value: Uint8Array): Uint8Array | undefined;
  export function putExpiring(key: Uint8Array, value: Uint8Array, expiresIn: bigint): Uint8Array | undefined;
  export function take(key: Uint8Array): Uint8Array | undefined;
  export function add(key: Uint8Array, by: bigint): bigint;
  export function entries(
    start: Uint8Array,
    end: Uint8Array | undefined,
    limit: number,
  ): Array<[Uint8Array, Uint8Array]>;
  export function entriesBack(
    start: Uint8Array,
    end: Uint8Array | undefined,
    limit: number,
  ): Array<[Uint8Array, Uint8Array]>;
  export function removeEntries(start: Uint8Array, end: Uint8Array | undefined, limit: number): number;
  export function entriesPacked(
    start: Uint8Array,
    end: Uint8Array | undefined,
    limit: number,
    order: Order,
  ): Uint8Array;
  export function getPacked(keys: Uint8Array): Uint8Array;
  export function putPacked(entries: Uint8Array, expiresIn: bigint | undefined): void;
}

declare module "oleaph:db/search@0.1.0" {
  export type Refusal = "undeclared" | "writing" | "unindexed";
  export interface Hit {
    key: Uint8Array;
    passage: number;
    text: string;
    score: bigint;
  }
  export function find(query: string, start: Uint8Array, end: Uint8Array | undefined, limit: number): Hit[];
}

declare module "oleaph:db/log@0.1.0" {
  export type Level = "debug" | "info" | "warn" | "error";
  export function print(level: Level, text: string): void;
}

declare module "oleaph:db/channels@0.1.0" {
  export type Message = { tag: "text"; val: string } | { tag: "binary"; val: Uint8Array };
  export function publish(channel: string, message: Message): void;
}

declare module "oleaph:db/objects@0.1.0" {
  export type Fault =
    | "undeclared"
    | "read-only"
    | "misnamed"
    | "no-such-bucket"
    | "bucket-exists"
    | "owned"
    | "no-such-key"
    | "exists"
    | "too-large"
    | "metadata-too-large"
    | "corrupt"
    | "unvouchable";
  export type When = "always" | "absent";
  export type Access = "read" | "write";
  export type Holder = { tag: "bearer" } | { tag: "principal"; val: Uint8Array };
  export interface Object {
    size: bigint;
    contentType: string;
    etag: string;
    metadata: Array<[string, string]>;
    created: bigint;
  }
  export interface Upload {
    body: Uint8Array;
    contentType: string;
    metadata: Array<[string, string]>;
  }
  export interface Voucher {
    prefix: string;
    access: Access;
    until: bigint;
    holder: Holder;
  }
  export function create(bucket: string): void;
  export function head(bucket: string, key: string): Object;
  export function read(bucket: string, key: string): Uint8Array;
  export function put(bucket: string, key: string, upload: Upload, when: When): Object;
  function remove(bucket: string, key: string): void;
  export { remove as delete };
  export function list(bucket: string, prefix: string, after: string, limit: number): Array<[string, Object]>;
  export function vouch(bucket: string, id: Uint8Array, voucher: Voucher): void;
  export function revoke(bucket: string, id: Uint8Array): void;
  export function open(bucket: string, key: string, until: bigint): void;
  export function close(bucket: string, key: string): void;
}

declare module "oleaph:db/clock@0.1.0" {
  export function now(): bigint;
}

declare module "oleaph:db/formats@0.1.0" {
  export function writing(): number | undefined;
}

declare module "oleaph:db/caller@0.1.0" {
  export type Caller =
    | { tag: "anonymous" }
    | { tag: "principal"; val: Uint8Array }
    | { tag: "shard" };
  export function get(): Caller;
  export function daemon(): string | undefined;
}

declare module "oleaph:db/words@0.1.0" {
  export type Fault = "undeclared" | "read-only" | "malformed" | "untimely" | "withdrawn";
  export interface Word {
    audience: string;
    person: Uint8Array;
    key: Uint8Array;
    until: bigint;
  }
  export function give(word: Word): Uint8Array;
  export function withdraw(name: Uint8Array): boolean;
}

declare module "oleaph:db/gql@0.1.0" {
  export type Code =
    | "invalid-argument"
    | "already-exists"
    | "node-not-found"
    | "type-mismatch"
    | "constraint-violation"
    | "limit-exceeded"
    | "query-failed"
    | "rejected"
    | "internal";
  export interface Failure {
    code: Code;
    message: string;
  }
  export type Eyes = "app" | "caller";
  export function query(asked: Uint8Array, eyes: Eyes): Uint8Array;
}

declare module "oleaph:db/cached@0.1.0" {
  export function query(asked: Uint8Array): Uint8Array;
}

declare module "oleaph:db/results@0.1.0" {
  export function get(name: string, argument: Uint8Array): Uint8Array;
}

declare module "oleaph:db/outcalls@0.1.0" {
  export type Method = "get" | "head" | "post" | "put" | "patch" | "delete";
  export interface Request {
    method: Method;
    url: string;
    headers: Array<[string, Uint8Array]>;
    body: Uint8Array;
    limit: number;
    handler: string;
    prefixes: Uint8Array[];
    context: Uint8Array;
  }
  export interface Message {
    app: string;
    procedure: string;
    keys: Uint8Array[];
    args: Uint8Array[];
    handler: string;
    prefixes: Uint8Array[];
    context: Uint8Array;
  }
  export interface Timer {
    at: bigint;
    handler: string;
    prefixes: Uint8Array[];
    context: Uint8Array;
  }
  export function send(request: Request): void;
  export function sendMessage(message: Message): void;
  export function callDaemon(daemon: string, request: Request, within: bigint | undefined): void;
  export function schedule(timer: Timer): void;
}
