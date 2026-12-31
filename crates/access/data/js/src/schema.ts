import { DecodeError } from "./decode-error.ts";

/**
 * What says how a value is to be, and finds out if it is: a schema of Zod,
 * Valibot, ArkType or another library that keeps to https://standardschema.dev,
 * whose interface this is.
 */
export interface StandardSchema<T> {
  readonly "~standard": {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (value: unknown) => Checked<T> | Promise<Checked<T>>;
  };
}

/** What a schema makes of a value: another, or what is wrong with it. */
export type Checked<T> =
  | { readonly value: T; readonly issues?: undefined }
  | { readonly issues: readonly Issue[] };

/** One thing that is wrong with a value, and where in it. */
export type Issue = {
  readonly message: string;
  readonly path?: readonly (PropertyKey | { readonly key: PropertyKey })[] | undefined;
};

function shown({ message, path = [] }: Issue): string {
  const keys = path.map((part) => String(typeof part === "object" ? part.key : part));
  return keys.length === 0 ? message : `${keys.join(".")}: ${message}`;
}

/** What `schema` makes of `value`; fails with a {@link DecodeError} if it refuses it. */
export function checked<T>(schema: StandardSchema<T>, value: unknown): T {
  const found = schema["~standard"].validate(value);
  if (found instanceof Promise) {
    // Nobody waits for it, so its failure is no one's either.
    found.catch(() => {});
    throw new TypeError("a schema of stored values has to check at once, not async");
  }
  if (found.issues !== undefined) {
    throw new DecodeError(found.issues.map(shown).join("; "), { cause: found.issues });
  }
  return found.value;
}
