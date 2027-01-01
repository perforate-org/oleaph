/**
 * Which format a value in an app's area is kept in: the layout of
 * `oleaph-data`'s `Format`. A format goes by the number of the change that
 * made it, and the one from before every change by 1.
 */

import { DecodeError } from "./decode-error.ts";

/** What a value that says its format begins with: no text has this byte. */
const MARK = 0xc1;

/** The most bytes that say a number of 32 bits. */
const LONGEST = 5;

const NONE: readonly number[] = [];

/** Whether `kept`, a value in an app's area, says its format: one that does not is in the first. */
export const isMarked = (kept: Uint8Array): boolean => kept[0] === MARK;

/** What goes before `value`, which is in `format`, as an app's area keeps it. */
export function markOf(format: number, value: Uint8Array): readonly number[] {
  if (format === 1 && value[0] !== MARK) {
    return NONE;
  }
  const marks = [MARK];
  let left = format;
  while (left > 0x7f) {
    marks.push((left & 0x7f) | 0x80);
    left = Math.floor(left / 0x80);
  }
  marks.push(left);
  return marks;
}

/** `value`, which is in `format`, as an app's area keeps it. */
export function mark(format: number, value: Uint8Array): Uint8Array {
  const marks = markOf(format, value);
  if (marks.length === 0) {
    return value;
  }
  const marked = new Uint8Array(marks.length + value.length);
  marked.set(marks);
  marked.set(value, marks.length);
  return marked;
}

/** The format of the value that an app's area keeps as `kept`, and the value. */
export function split(kept: Uint8Array): [format: number, value: Uint8Array] {
  if (kept[0] !== MARK) {
    return [1, kept];
  }
  let format = 0;
  for (let at = 0; at < LONGEST; at += 1) {
    const byte = kept[at + 1];
    if (byte === undefined) break;
    format += (byte & 0x7f) * 0x80 ** at;
    if (byte < 0x80) {
      if (byte === 0 || format >= 2 ** 32) break;
      return [format, kept.subarray(at + 2)];
    }
  }
  throw new DecodeError("not the mark of a format");
}
