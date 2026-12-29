// The repositories that the node's GitHub App reads, as one is looked for among them.
import type { Picked } from "./api";

/** How many are offered at once. */
const SOME = 5;

const VISIBILITIES = { public: "Public", private: "Private", internal: "Internal" } as const;

/** Who sees `one`, in a word. */
export function visibilityOf(one: Picked): string {
  return VISIBILITIES[one.visibility];
}

/** What `one` is called at GitHub, with its owner. */
export function calledOf({ url }: Picked): string {
  return url.split("/").slice(3).join("/");
}

const plain = (typed: string) => typed.trim().toLowerCase();

/** The one of `all` that `typed` names, if it does. */
export function named(all: readonly Picked[], typed: string): Picked | null {
  return all.find(({ url }) => url.toLowerCase() === plain(typed)) ?? null;
}

/** Those of `all` that `typed` may be the start of, and how many more there are. */
export function offered(all: readonly Picked[], typed: string): { readonly some: readonly Picked[]; readonly more: number } {
  const like = named(all, typed) === null ? all.filter(({ url }) => url.toLowerCase().includes(plain(typed))) : [];
  return { some: like.slice(0, SOME), more: Math.max(like.length - SOME, 0) };
}
