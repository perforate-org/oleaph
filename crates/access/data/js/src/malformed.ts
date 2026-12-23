/** Why bytes did not read as the key or value a map holds. */
export type Why =
  | "truncated"
  | "trailing"
  | "escape"
  | "utf8"
  | "truth"
  | "integer"
  | "node"
  | "outside";

/** Bytes that did not read as the key or value a map holds. */
export class Malformed extends Error {
  readonly why: Why;

  constructor(why: Why) {
    super(`malformed: ${why}`);
    this.name = "Malformed";
    this.why = why;
  }
}
