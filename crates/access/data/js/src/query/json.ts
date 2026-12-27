/** JSON documents, and how they lie as bytes. */

import { DecodeError } from "../decode-error.ts";
import type { Reader, Writer } from "../frame.ts";

/** What a document or a part of one is, as `JSON.parse` has it. */
export type JsonValue =
  | null
  | boolean
  | number
  | string
  | readonly JsonValue[]
  | { readonly [key: string]: JsonValue };

/**
 * A JSON document to give a query as a parameter: `new Json({ tags: ["a"] })`.
 * A query answers one as the value itself. A column of the type `json` takes
 * an object or an array as it is; a string alone is read as the text of a
 * document, so `new Json("a")` is how to give it the string.
 */
export class Json {
  /** What `JSON.stringify` keeps of the value that it was made of. */
  readonly value: JsonValue;

  constructor(value: unknown) {
    const text: string | undefined = JSON.stringify(value);
    if (text === undefined) {
      throw new TypeError(`JSON has no ${typeof value}`);
    }
    this.value = JSON.parse(text);
  }

  toJSON(): JsonValue {
    return this.value;
  }
}

/** What the lower half of the first byte of a value says that it is. */
const Kind = { null: 0, false: 1, true: 2, integer: 3, decimal: 4, text: 5, array: 6, object: 7 } as const;

/** The most bytes whose number fits in the upper half of that byte. */
const SHORT = 11;

const TO_UTF8 = new TextEncoder();
const UTF8 = new TextDecoder();

/** Lays out `value` as `leaph_gql`'s `Json` keeps it: equal documents lie alike. */
export function putDocument(out: Writer, value: JsonValue): Writer {
  return out.bytes(document(value));
}

function document(value: JsonValue): Uint8Array {
  if (value === null) return laid(Kind.null, []);
  switch (typeof value) {
    case "boolean":
      return laid(value ? Kind.true : Kind.false, []);
    case "number":
      return numeral(value);
    case "string":
      return laid(Kind.text, [TO_UTF8.encode(value)]);
    default:
      return isArray(value)
        ? laid(Kind.array, value.map(document))
        : laid(Kind.object, Object.entries(value).map(keyed).sort(byKey).flat());
  }
}

/** Tells an array by its type as well: `Array.isArray` knows no readonly one. */
const isArray = (value: object): value is readonly JsonValue[] => Array.isArray(value);

type Field = readonly [key: Uint8Array, value: Uint8Array];

const keyed = ([key, value]: [string, JsonValue]): Field => [document(key), document(value)];

/** The shorter key first, and of two as long the one whose UTF-8 sorts first. */
function byKey([one]: Field, [other]: Field): number {
  const differs = one.findIndex((byte, at) => byte !== other[at]);
  return one.length - other.length || (one[differs] ?? 0) - (other[differs] ?? 0);
}

/** An integer of 64 bits in as few bytes as it fits, or the digits of another number. */
function numeral(value: number): Uint8Array {
  const digits = String(value);
  if (!/^-?\d+$/.test(digits) || BigInt.asIntN(64, BigInt(digits)) !== BigInt(digits)) {
    return laid(Kind.decimal, [TO_UTF8.encode(digits)]);
  }
  const whole = BigInt(digits);
  const width = [0, 1, 2, 3, 4, 5, 6, 7, 8].find((bytes) => BigInt.asIntN(8 * bytes, whole) === whole);
  const bytes = Array.from({ length: width ?? 8 }, (_, at) => Number((whole >> BigInt(8 * at)) & 0xffn));
  return laid(Kind.integer, [Uint8Array.from(bytes)]);
}

/** A value of `kind`: the byte that says so, how long `parts` are, and them. */
function laid(kind: number, parts: readonly Uint8Array[]): Uint8Array {
  const length = parts.reduce((sum, part) => sum + part.length, 0);
  const head = headed(kind, length);
  const bytes = new Uint8Array(head.length + length);
  bytes.set(head);
  parts.reduce((at, part) => {
    bytes.set(part, at);
    return at + part.length;
  }, head.length);
  return bytes;
}

function headed(kind: number, length: number): number[] {
  if (length <= SHORT) return [kind | (length << 4)];
  const [half, width] = length < 2 ** 8 ? [12, 1] : length < 2 ** 16 ? [13, 2] : [14, 4];
  const bytes = Array.from({ length: width }, (_, at) => Math.floor(length / 2 ** (8 * at)) % 256);
  return [kind | (half << 4), ...bytes];
}

/** The document that `read` is at. */
export function readDocument(read: Reader): JsonValue {
  return new Parts(read.bytes()).value();
}

/** The values that lie one after another in some bytes. */
class Parts {
  readonly #bytes: Uint8Array;
  #at = 0;

  constructor(bytes: Uint8Array) {
    this.#bytes = bytes;
  }

  value(): JsonValue {
    const head = this.#byte();
    const rest = this.#taken(this.#length(head >> 4));
    switch (head & 0xf) {
      case Kind.null:
        return null;
      case Kind.false:
        return false;
      case Kind.true:
        return true;
      case Kind.integer:
        return integer(rest);
      case Kind.decimal:
        return Number(UTF8.decode(rest));
      case Kind.text:
        return UTF8.decode(rest);
      case Kind.array:
        return new Parts(rest).#each((parts) => parts.value());
      case Kind.object:
        return Object.fromEntries(new Parts(rest).#each((parts) => [parts.value(), parts.value()]));
      default:
        throw new DecodeError("a JSON value of a kind unknown here");
    }
  }

  /** What `one` reads, until nothing is left. */
  #each<T>(one: (parts: Parts) => T): T[] {
    const all: T[] = [];
    while (this.#at < this.#bytes.length) all.push(one(this));
    return all;
  }

  /** How many bytes follow, where the upper half of the first is `half`. */
  #length(half: number): number {
    if (half <= SHORT) return half;
    const bytes = this.#taken(2 ** (half - SHORT - 1));
    return bytes.reduceRight((length, byte) => length * 256 + byte, 0);
  }

  #byte(): number {
    return this.#taken(1)[0] ?? 0;
  }

  #taken(length: number): Uint8Array {
    const end = this.#at + length;
    if (end > this.#bytes.length) {
      throw new DecodeError("a JSON document ends too early");
    }
    const taken = this.#bytes.subarray(this.#at, end);
    this.#at = end;
    return taken;
  }
}

/** The integer in `bytes`, the lowest first, the nearest number if it is large. */
function integer(bytes: Uint8Array): number {
  const whole = bytes.reduceRight((whole, byte) => (whole << 8n) | BigInt(byte), 0n);
  return Number(BigInt.asIntN(8 * bytes.length, whole));
}
