// The imports of the `oleaph:db` world, as ComponentizeJS gives them to
// JS: `list<u8>` is a `Uint8Array`, 64-bit integers are `bigint`s, an
// `option` is a value or `undefined`, and a `result`'s error is thrown.

declare module "oleaph:db/keys@0.1.0" {
  export function get(key: Uint8Array): Uint8Array | undefined;
  export function put(key: Uint8Array, value: Uint8Array): Uint8Array | undefined;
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
}

declare module "oleaph:db/shared@0.1.0" {
  export function get(key: Uint8Array): Uint8Array | undefined;
  export function put(key: Uint8Array, value: Uint8Array): Uint8Array | undefined;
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
}

declare module "oleaph:db/channels@0.1.0" {
  export type Message = { tag: "text"; val: string } | { tag: "binary"; val: Uint8Array };
  export function publish(channel: string, message: Message): void;
}

declare module "oleaph:db/clock@0.1.0" {
  export function now(): bigint;
}

declare module "oleaph:db/caller@0.1.0" {
  export type Caller =
    | { tag: "anonymous" }
    | { tag: "principal"; val: Uint8Array }
    | { tag: "shard" };
  export function get(): Caller;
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
  export function query(asked: Uint8Array): Uint8Array;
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
  export function schedule(timer: Timer): void;
}
