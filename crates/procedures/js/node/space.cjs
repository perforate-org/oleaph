// Where node/fs.cjs keeps what an app writes: the map `oleaph.fs` of the
// app's space, a record by path.
"use strict";

const { Map, db, keys, values } = require("../src/index.ts");

const FILES = Map.named("oleaph.fs", keys.text, values.bytes);

/** At most this many records lie under a directory that is listed. */
const MOST_LISTED = 100_000;

module.exports = {
  /** The record at `at`, if one is written. */
  read: (at) => db.get(FILES, at),
  /** Writes `record` at `at`. */
  write: (at, record) => {
    db.put(FILES, at, record);
  },
  /** Removes the record at `at`. */
  remove: (at) => {
    db.remove(FILES, at);
  },
  /** The records under the directory `at` (which ends in `/`), deep. */
  under: (at) =>
    db.range(
      FILES,
      { from: { key: at, inclusive: false }, to: { key: `${at.slice(0, -1)}0`, inclusive: false } },
      MOST_LISTED,
    ),
  /** Whether `error` is the host's refusal to write in a read-only call. */
  readOnly: (error) => error?.name === "Refused" && error.refusal === "read-only",
};
