/** What `Namespace.change` does to a value, given the one it holds. */

/** A decision on a value of type `V`, and what to answer the caller. */
export type Change<V, T> =
  | { readonly kind: "keep"; readonly answer: T }
  | { readonly kind: "put"; readonly value: V; readonly answer: T }
  | { readonly kind: "remove"; readonly answer: T };

/** Leaves the value as it is. */
function keep(): Change<never, undefined>;
function keep<T>(answer: T): Change<never, T>;
function keep<T>(answer?: T): Change<never, T | undefined> {
  return { kind: "keep", answer };
}

/** Gives the key `value`. */
function put<V>(value: V): Change<V, undefined>;
function put<V, T>(value: V, answer: T): Change<V, T>;
function put<V, T>(value: V, answer?: T): Change<V, T | undefined> {
  return { kind: "put", value, answer };
}

/** Removes the key. */
function remove(): Change<never, undefined>;
function remove<T>(answer: T): Change<never, T>;
function remove<T>(answer?: T): Change<never, T | undefined> {
  return { kind: "remove", answer };
}

export const Change = { keep, put, remove } as const;
