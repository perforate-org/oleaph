/**
 * What does not read as the type it is said to be of: the bytes of a key or a
 * value of a map, or a value in the result of a query.
 */
export class DecodeError extends Error {
  constructor(message: string, options?: ErrorOptions) {
    super(message, options);
    this.name = "DecodeError";
  }
}
