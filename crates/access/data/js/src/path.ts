/**
 * Where a key of an app's area lies: the layout of `oleaph-data`'s `Path` and
 * `Located`, which says why no two scopes share a key.
 */

import { DecodeError } from "./decode-error.ts";
import { Writer } from "./frame.ts";
import { putEscaped, Reader, readEscaped } from "./key.ts";

/** The byte that starts a plot: see `oleaph-data`'s `Map::in_plot`. */
export const PLOT = 0xff;

/** The first byte of every scope, which no text has. */
export const SCOPE = 0xfe;

/**
 * How many pages of a volume, a journal or a queue lie on one shard whatever
 * happens: 16 MiB of them. See `oleaph-data`'s constant of the same name.
 */
export const TOGETHER = 4096;

/** What a step of a scope's path is. */
export const Step = { name: 1, text: 2, integer: 3, bytes: 4, kind: 5 } as const;

/** What a structure is, of those there are: the byte its keys follow. */
export const Standard = { map: 0x10, set: 0x11, cell: 0x12, volume: 0x13, journal: 0x14, queue: 0x15, limit: 0x16 } as const;

/** Where a key lies. */
export type Located = {
  /** The plot, as a key of its type lies, if it lies in one. */
  readonly plot: Uint8Array | undefined;
  /** The keys that its scope is split by, in order. */
  readonly parts: readonly (string | bigint | Uint8Array)[];
  /** The same key in no plot, and in a scope that nothing splits. */
  readonly key: Uint8Array;
};

/** Where `key` of an app's area lies. */
export function locate(key: Uint8Array): Located {
  if (key[0] !== PLOT) {
    return { plot: undefined, ...unsplit(key) };
  }
  const reader = new Reader(key.subarray(1));
  return { plot: readEscaped(reader).slice(), ...unsplit(reader.rest()) };
}

/** Where what is named `name` in no plot and split by nothing lies that `key` is of. */
export function pathIn(key: Uint8Array, name: Uint8Array): Uint8Array {
  const reader = new Reader(key);
  if (key[0] === PLOT) {
    reader.byte();
    readEscaped(reader);
  }
  const left = new Writer().byte(reader.byte());
  const same = (bytes: Uint8Array) => bytes.length === name.length && bytes.every((byte, at) => byte === name[at]);
  while (!same(left.frame)) {
    const tag = reader.byte();
    const named = readEscaped(reader);
    if (tag === Step.name || tag === Step.kind) {
      putEscaped(named, left.byte(tag));
    }
  }
  return key.slice(0, key.length - reader.rest().length);
}

const utf8 = new TextDecoder("utf-8", { fatal: true });

/** `key` without the keys that its scope is split by, and those. */
function unsplit(key: Uint8Array): Omit<Located, "plot"> {
  if (key[0] !== SCOPE) {
    return { parts: [], key };
  }
  const [reader, parts, left] = [new Reader(key.subarray(1)), [] as Located["parts"][number][], new Writer().byte(SCOPE)];
  for (;;) {
    const tag = reader.byte();
    switch (tag) {
      case Step.name:
      case Step.kind:
        putEscaped(readEscaped(reader), left.byte(tag));
        break;
      case Step.text:
        parts.push(utf8.decode(readEscaped(reader)));
        break;
      case Step.integer:
        parts.push(BigInt(utf8.decode(readEscaped(reader))));
        break;
      case Step.bytes:
        parts.push(readEscaped(reader).slice());
        break;
      case Standard.map:
      case Standard.set:
      case Standard.cell:
      case Standard.volume:
      case Standard.journal:
      case Standard.queue:
      case Standard.limit:
        return { parts, key: left.byte(tag).raw(reader.rest()).frame.slice() };
      default:
        throw new DecodeError("the key is of no scope");
    }
  }
}
