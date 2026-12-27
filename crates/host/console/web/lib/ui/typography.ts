// Text roles as classes and styles: a type role, digits of one width, a key's name.

import type { TextStyle } from "nsh";

import type { TypeRole } from "./theme";
import { font } from "./theme";
import { weightClass } from "./look";

/** Tailwind's `tabular-nums` utility, the one class every component's figures wear. */
export const tabularNumerals = "tabular-nums";

/**
 * A type role as a class string: `text-[14px] leading-[20px] tracking-[0px] font-[500]`.
 * `size` picks the role's size, leading and tracking; `weight` the role whose weight it takes — the
 * same role unless a host takes a size from one and a weight from another, as a table cell does
 * (`typeClass("label", "body")`).
 */
export function typeClass(size: TypeRole, weight: TypeRole = size): string {
  return [
    `text-[${font.size(size)}px]`,
    `leading-[${font.lineHeight(size)}px]`,
    `tracking-[${font.letterSpacing(size)}px]`,
    weightClass(font.weight(weight)),
  ]
    .filter(Boolean)
    .join(" ");
}

/** A key's name: the detail role's size, the label role's weight, one line. */
export function kbdKeyText(): TextStyle {
  return {
    fontSize: font.size("detail"),
    fontWeight: font.weight("label"),
    numberOfLines: 1,
  };
}
