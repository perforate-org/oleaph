/** What a filter compares a field with. */
export type FilterValue = string | number | boolean | null;

/**
 * A filter with values in it, written so that no value is read as a part of
 * the condition:
 *
 * ```ts
 * filter`customer = ${name} AND state IN ${["paid", "sent"]}`
 * ```
 */
export function filter(
  text: TemplateStringsArray,
  ...values: (FilterValue | readonly FilterValue[])[]
): string {
  const written = values.map((value) =>
    typeof value === "object" && value !== null
      ? `(${value.map(literal).join(", ")})`
      : literal(value),
  );
  return String.raw({ raw: text }, ...written);
}

/** `value` as a filter has it. */
export function literal(value: FilterValue): string {
  if (typeof value === "number" && !Number.isFinite(value)) {
    throw new TypeError(`a filter compares with no ${value}`);
  }
  return typeof value === "string" ? `'${value.replaceAll("'", "''")}'` : String(value);
}

/** The field at `path` as a filter has it, whatever its name is. */
export function fieldAt(path: string): string {
  const names = path.split(".");
  return names.map((name) => `"${name.replaceAll('"', '""')}"`).join(".");
}
