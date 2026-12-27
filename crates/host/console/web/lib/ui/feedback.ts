// The focus ring and disabled looks as classes.

import type { ViewStyle } from "nsh";

import {
  activeSpec,
  colors,
  control,
  feedback,
  type FocusRingValues,
  HALO_ALPHA,
  resolveColor,
  RING_SEPARATOR,
} from "./theme";
import { arbitraryValue, lookClasses, type LookState, type LookVariant, stateClass } from "./look";

/** The states a focus ring can hang on. */
type FocusState = "focus" | "focus-within" | "focus-visible";

/** The theme role a ring draws in: `ring`, a field's accent `primary-line`, or the danger tone. */
export type FocusTone = "ring" | "primary-line" | "destructive";

/** Options of `focusRingClass`. */
interface FocusRingClassOptions {
  /** The role the ring draws in: `ring` by default. */
  tone?: FocusTone;
  /** Where the ring sits; the theme's offset by default. */
  offset?: number;
  /** Draw the ring inside the node: its offset is its width, negated. */
  inset?: boolean;
  /** Draw another ring than the active `feedback.focus` (a field's accent outline). */
  values?: FocusRingValues;
  /** Include the invisible ring at rest, so a field's edge can fade into it. */
  rest?: boolean;
}

/** The ring the theme states, or the one a control passed. */
const activeRing = (values?: FocusRingValues): FocusRingValues => values ?? feedback.focus;

/** The ring's offset: inside by its width, or the theme's / the caller's own. */
const ringOffset = (ring: FocusRingValues, o?: { offset?: number; inset?: boolean }): number =>
  o?.inset ? -ring.width : (o?.offset ?? ring.offset);

/**
 * The same ring as classes in `state`, for a node that takes only classes: generated from the
 * theme's style, width and offset, so a Material outline keeps its offset and a WinUI double ring
 * its separator. `rest` keeps the ring invisible at rest (a field whose edge fades into it).
 */
export function focusRingClass(
  state: FocusState | `group-${FocusState}` = "focus-visible",
  o?: FocusRingClassOptions,
): string {
  const ring = activeRing(o?.values);
  const tone = o?.tone ?? "ring";
  const offset = ringOffset(ring, o);
  const focusOffset = ring.style === "double" ? offset + RING_SEPARATOR : offset;
  const prefix = o?.rest ? "" : `${state}:`;
  const parts = [
    `${prefix}outline-[${ring.width}px]`,
    `${prefix}outline-offset-[${o?.rest ? offset : focusOffset}px]`,
  ];
  if (o?.rest) parts.push(`outline-${tone}/0`);
  if (ring.style === "halo") {
    const haloOpacity = ring.haloOpacity ?? activeSpec().feedback.focus.haloOpacity ?? HALO_ALPHA;
    parts.push(`${state}:outline-${tone}/[${haloOpacity}]`);
    return parts.join(" ");
  }
  parts.push(`${state}:outline-${tone}`);
  if (ring.style === "double") {
    // ring: the focus ring's separator between its two outlines.
    const inner = resolveColor(activeSpec().feedback.focus.innerColor) ?? colors.card;
    // At rest the base offset is the plain one; the ring's own offset and its separator show
    // with the state. With no rest states, the base offset already carries `focusOffset`.
    if (o?.rest) parts.push(`${state}:outline-offset-[${focusOffset}px]`);
    parts.push(`${state}:shadow-[0_0_0_${RING_SEPARATOR}px_${arbitraryValue(inner)}]`);
  }
  return parts.join(" ");
}

/**
 * The face a disabled control turns over to where the theme states one (`feedback.disabled.
 * replaceFace`), else `null`: a filled button's or a field's box becomes the theme's disabled
 * surface instead of fading its content.
 */
export function disabledFace(): ViewStyle | null {
  return feedback.disabled.replaceFace ? feedback.disabled.style : null;
}

/**
 * The same fade as a class in `state` (`disabled`, or `group-disabled` for a row's content), for a
 * node that takes only classes.
 */
export function disabledClass(state = "disabled"): string {
  const fade = `opacity-[${feedback.disabled.contentOpacity}]`;
  return state ? `${state}:${fade}` : fade;
}

/** The disabled fade as a class where the theme keeps the face, nothing where `disabledFace()` replaces it. */
export function disabledFadeClass(state = "disabled"): string {
  return feedback.disabled.replaceFace ? "" : disabledClass(state);
}

/**
 * A pressed row's dim as a class, at `feedback.passive.pressedOpacity`, for a node that takes only
 * classes. The `enabled:` variant keeps it off while disabled, so disabled wins over pressed even
 * when a static item class carries both states.
 */
export function pressedClass(state = "enabled:active"): string {
  return `${state}:opacity-[${feedback.passive.pressedOpacity}]`;
}

/**
 * A state class while the control is enabled, and none while it is disabled: disabled wins over
 * hover, active and the other lower states that would otherwise stack another state class on it.
 */
export function enabledStateClass(
  disabled: boolean,
  style: ViewStyle | null | undefined,
  state: LookState,
): string | undefined {
  return disabled ? undefined : lookClasses(style, state).class;
}

/**
 * The ink a fill brings, as a class in `state` — nothing where the ink is the page's own, since that
 * class would say nothing and would still outrank an app's plain class on the same row.
 */
export function fillInkClass(ink: string | undefined, state?: LookVariant): string {
  if (!ink || ink === resolveColor(colors.foreground)) return "";
  const plain = lookClasses({ color: ink }).class;
  return state ? stateClass(plain, state) : plain;
}

/** A popup row's groups: the one its content's state classes follow, and a named one for
 * `currentRowInk`, since a part can sit in a nearer group of its own (a menu's mark, in the
 * indicator). */
export const popupRowGroup = "group group/row";

/**
 * The ink of a popup row's note, icon, mark or toned label while its row (`popupRowGroup`) is the
 * current one, as a class after the part's own; none where the theme's highlight is a wash they
 * read on (`list.option.contentInk`). The focus is the state: a popup moves it with the pointer
 * and with the keys, and never onto a disabled row.
 */
export function currentRowInk(key: "color" | "tintColor" | "backgroundColor"): string {
  const ink = control("list").option.contentInk;
  return ink === null ? "" : `group-focus/row:${lookClasses({ [key]: ink }).class}`;
}
