/** Exact decimal numbers. */

/** The most digits, in all and after the point. */
const DIGITS = 38;
const END = 10n ** BigInt(DIGITS);

/**
 * An exact decimal number: `units` divided by ten as many times as `scale`
 * says. `new Decimal(1250n, 2)` is 12.50, as is `Decimal.parse("12.50")`.
 * GQL makes them of decimal literals, and by dividing integers.
 *
 * The zeros at its end are for show: a query takes 12.50 for 12.5, and
 * {@link Decimal.equals} does as well. A result has those that its column is
 * declared with: two digits after the point for a `DECIMAL(10, 2)`.
 */
export class Decimal {
  /** Of up to 38 digits, not counting zeros at the end that are after the point. */
  readonly units: bigint;
  /** From 0 to 38. */
  readonly scale: number;

  constructor(units: bigint, scale = 0) {
    if (!Number.isInteger(scale) || scale < 0 || scale > DIGITS) {
      throw new RangeError(`${scale} is no integer from 0 to ${DIGITS}`);
    }
    this.units = units;
    this.scale = scale;
    const shortest = this.shortest().units;
    if (shortest <= -END || shortest >= END) {
      throw new RangeError(`${units} has more than the ${DIGITS} digits of a decimal`);
    }
  }

  /** Its units and scale without zeros at the end that are after the point. */
  shortest(): { readonly units: bigint; readonly scale: number } {
    let { units, scale } = this;
    while (scale > 0 && units % 10n === 0n) {
      units /= 10n;
      scale -= 1;
    }
    return { units, scale };
  }

  /** The same number with at least `scale` digits after the point: 2.5 as 2.50. */
  padded(scale: number): Decimal {
    const more = scale - this.scale;
    return more > 0 ? new Decimal(this.units * 10n ** BigInt(more), scale) : this;
  }

  /** Whether `other` is the same number: 2.50 is 2.5. */
  equals(other: Decimal): boolean {
    const [one, another] = [this.shortest(), other.shortest()];
    return one.units === another.units && one.scale === another.scale;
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
