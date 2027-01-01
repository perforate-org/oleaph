/**
 * How queries and their results cross to the Rust side of an app or a client,
 * for the two packages and nobody else.
 */

export { isMarked, markOf } from "./format.ts";
export { Reader, Writer } from "./frame.ts";
export { locate, pathIn, SCOPE, Standard, Step, TOGETHER } from "./path.ts";
export * as asks from "./query/ask.ts";
export type { Ask, Within } from "./query/ask.ts";
export { readResult } from "./query/result.ts";
export { putRecord, readValue } from "./query/value.ts";
