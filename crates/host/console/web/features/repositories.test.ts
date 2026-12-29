import { expect, test } from "nsh/test";

import type { Picked } from "./api";
import { calledOf, named, offered, visibilityOf } from "./repositories";

const picked = (name: string): Picked => ({ url: `https://github.com/${name}`, visibility: "private" });
const all = ["octocat/Shop", "octocat/mailer", "acme/shop", "acme/a", "acme/b", "acme/c"].map(picked);

test("repositories are offered by any part of what they are called, a few at a time", () => {
  const names = (typed: string) => offered(all, typed).some.map(calledOf);
  expect(names(" shop")).toEqual(["octocat/Shop", "acme/shop"]);
  expect(names("https://github.com/octocat/")).toEqual(["octocat/Shop", "octocat/mailer"]);
  expect(names("https://gitlab.com/")).toEqual([]);
  expect(names("").length).toBe(5);
  expect(offered(all, "").more).toBe(1);
  expect(offered(all, "shop").more).toBe(0);
});

test("one that is named in full is not offered again", () => {
  const typed = "https://github.com/octocat/shop ";
  expect(named(all, typed)).toEqual(all[0] ?? null);
  expect(offered(all, typed)).toEqual({ some: [], more: 0 });
  expect(named(all, "https://github.com/octocat")).toBe(null);
  expect(visibilityOf(picked("acme/a"))).toBe("Private");
});
