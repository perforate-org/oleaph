/** Universally unique identifiers. */

/**
 * A UUID, which a column of the type `uuid` keeps:
 * `Uuid.parse(crypto.randomUUID())` is a new one. To a query a text is none,
 * even when it looks like one.
 */
export class Uuid {
  /** In lower case, with its hyphens. */
  readonly text: string;

  private constructor(text: string) {
    this.text = text;
  }

  /** The one that `text` writes: 32 hexadecimal digits in groups of 8, 4, 4, 4 and 12. */
  static parse(text: string): Uuid {
    if (!/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(text)) {
      throw new RangeError(`${text} is no UUID`);
    }
    return new Uuid(text.toLowerCase());
  }

  /** The one of these 16 bytes. */
  static fromBytes(bytes: Uint8Array): Uuid {
    if (bytes.length !== 16) {
      throw new RangeError(`a UUID has 16 bytes, not ${bytes.length}`);
    }
    const digits = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
    return new Uuid(digits.replace(/^(.{8})(.{4})(.{4})(.{4})/, "$1-$2-$3-$4-"));
  }

  toBytes(): Uint8Array {
    const digits = this.text.replaceAll("-", "");
    return Uint8Array.from({ length: 16 }, (_, at) => parseInt(digits.slice(2 * at, 2 * at + 2), 16));
  }

  /** Whether `other` is the same: two objects of one UUID are not `===`. */
  equals(other: Uuid): boolean {
    return this.text === other.text;
  }

  /** {@link Uuid.text}. */
  toString(): string {
    return this.text;
  }

  toJSON(): string {
    return this.text;
  }
}
