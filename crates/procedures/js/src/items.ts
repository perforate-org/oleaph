/**
 * What `values` gives, as an array. The engine that runs apps interprets JS,
 * and a step of an iterator takes it some 2 µs, but a step over an array a
 * tenth of that.
 */
export function items<T>(values: Iterable<T>): readonly T[] {
  return Array.isArray(values) ? values : Array.from(values);
}
