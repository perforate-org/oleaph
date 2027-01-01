import { type RangeOptions, readLimit, type TypedMap } from "@oleaph/data";
import type { Answer } from "./frame.ts";
import { type Reader, Writer } from "@oleaph/data/wire";

/** What says whether a span has an end. */
const UNBOUNDED = 0;
const BEFORE = 1;

const ASCENDING = 0;
const DESCENDING = 1;

/** No limit: the largest integer of 64 bits, as the bytes of a signed one. */
const UNLIMITED = -1n;

/**
 * What `options` ask for of `map`, as `oleaph_storage::Window` lies as bytes,
 * or `undefined` when that is nothing.
 */
export function encodeWindow<K, V>(
  map: TypedMap<K, V>,
  options: RangeOptions<K>,
): Uint8Array | undefined {
  const limit = readLimit(options);
  const span = map.span(options);
  if (span === undefined || limit === 0) {
    return undefined;
  }
  const frame = new Writer().bytes(span.start);
  if (span.end === undefined) {
    frame.byte(UNBOUNDED);
  } else {
    frame.byte(BEFORE).bytes(span.end);
  }
  return frame
    .byte(options.reverse ? DESCENDING : ASCENDING)
    .signed(limit === undefined ? UNLIMITED : BigInt(limit))
    .signed(UNLIMITED).frame;
}

/** The entries of `map` that `frame` holds. */
export function* entries<K, V>(map: TypedMap<K, V>, frame: Reader): Generator<[K, V], void> {
  while (frame.more) {
    yield entry(map, frame);
  }
}

/** The entry of `map` that is next in `read`. */
export function entry<K, V>(map: TypedMap<K, V>, read: Reader): [K, V] {
  return [map.readKey(read.bytes()), map.value.fromBytes(read.bytes())];
}

/** The value of `map` that is next in `read`, or `undefined` if there is none. */
export function value<K, V>(map: TypedMap<K, V>, read: Answer): V | undefined {
  const held = read.held();
  return held === undefined ? undefined : map.value.fromBytes(held);
}
