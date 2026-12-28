// What an operator types to link a repository, and what the node is asked then.
import type { Wish } from "./api";
import type { Space } from "./spaces";

/** What was typed, as it is: an empty line says nothing. */
export type Asked = { readonly [what in Exclude<keyof Wish, "space" | "publishing">]-?: string } & Pick<Wish, "publishing">;

export const BLANK: Asked = {
  app: "",
  node: "",
  repository: "",
  branch: "",
  bucket: "",
  build: "",
  token: "",
  publishing: "live",
};

/** What the node is asked for `asked` in `space`: nothing while something that it needs is missing. */
export function wished(space: Space, { publishing, ...lines }: Asked): Wish | null {
  const said = Object.entries(lines)
    .map(([what, line]) => [what, line.trim()] as const)
    .filter(([, line]) => line !== "");
  const { app, node, repository, ...rest }: Partial<typeof lines> = Object.fromEntries(said);
  return app === undefined || node === undefined || repository === undefined
    ? null
    : { space: space.name, app, node, repository, publishing, ...rest };
}
