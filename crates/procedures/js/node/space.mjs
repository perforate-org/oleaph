// Where node/fs.cjs keeps what an app writes: the map `oleaph.fs` of the
// app's space, a record by path.
//
// A module that names what it imports: one that is required is bundled
// whole, with what this has no use for.

import * as db from "../src/db.ts";
import { building } from "../src/build.ts";
import { defineMap, t } from "@oleaph/data";

const FILES = defineMap("oleaph.fs", t.text, t.bytes);

/** At most this many records lie under a directory that is listed. */
const MOST_LISTED = 100_000;

/** The record at `at`, if one is written: none while the app is built. */
export const read = (at) => (building() ? undefined : db.get(FILES, at));

/** Writes `record` at `at`. */
export const write = (at, record) => {
  db.put(FILES, at, record);
};

/** Removes the record at `at`. */
export const remove = (at) => {
  db.delete(FILES, at);
};

/** The records under the directory `at` (which ends in `/`), deep. */
export const under = (at) =>
  building() ? [] : db.range(FILES, { gt: at, lt: `${at.slice(0, -1)}0`, limit: MOST_LISTED });

/** Whether `error` is the host's refusal to write in a read-only call. */
export const readOnly = (error) => error?.name === "Refused" && error.refusal === "read-only";
