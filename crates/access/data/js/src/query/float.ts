/**
 * A number to give a query as a float. JavaScript does not tell `5.0` from
 * `5`, which a query takes for an integer: `new Float(5)` is a float
 * whichever number it holds. A query answers floats as plain numbers.
 */
export class Float {
  readonly value: number;

  constructor(value: number) {
    this.value = value;
  }

  valueOf(): number {
    return this.value;
  }
}
