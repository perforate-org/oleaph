/** Exact decimal numbers. */

/** The most digits after the point, and the first integer too large. */
const MOST_SCALE = 28;
const END = 1n << 96n;

/**
 * An exact decimal number: `units` divided by ten as many times as `scale`
 * says. `new Decimal(1250n, 2)` is 12.50, as is `Decimal.parse("12.50")`.
 * GQL makes them of decimal literals, and by dividing integers.
 */
export class Decimal {
  /** Less than 2^96, whatever its sign. */
  readonly units: bigint;
  /** From 0 to 28. */
  readonly scale: number;

  constructor(units: bigint, scale = 0) {
    if (units <= -END || units >= END) {
      throw new RangeError(`${units} does not fit in a decimal's 96 bits`);
    }
    if (!Number.isInteger(scale) || scale < 0 || scale > MOST_SCALE) {
      throw new RangeError(`${scale} is no integer from 0 to ${MOST_SCALE}`);
    }
    this.units = units;
    this.scale = scale;
  }

  /** The decimal that `text` writes, as `-12.50`. */
  static parse(text: string): Decimal {
    const [, whole, part = ""] = /^(-?[0-9]+)(?:\.([0-9]+))?$/.exec(text) ?? [];
    if (whole === undefined) {
      throw new RangeError(`${text} is no decimal`);
    }
    return new Decimal(BigInt(whole + part), part.length);
  }

  /** The float nearest to it. */
  toNumber(): number {
    return Number(this.toString());
  }

  toString(): string {
    const sign = this.units < 0n ? "-" : "";
    const digits = (this.units < 0n ? -this.units : this.units).toString();
    if (this.scale === 0) return sign + digits;
    const padded = digits.padStart(this.scale + 1, "0");
    return `${sign}${padded.slice(0, -this.scale)}.${padded.slice(-this.scale)}`;
  }
}
