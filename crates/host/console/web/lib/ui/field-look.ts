// The look every field control reads.

import type { InputStyle, KeyboardAppearance, ViewStyle } from "nsh";
import { reduceMotion } from "nsh";

import {
  alpha,
  colors,
  control,
  controlFace,
  controlHeight,
  feedback,
  font,
  isDark,
  motion,
  rounded,
  shape,
  stroke,
  terminal,
  TERMINAL_COLUMN,
  TERMINAL_ROW,
} from "./theme";
import { disabledClass, disabledFace } from "./feedback";
import {
  type EdgeFocus,
  fieldCornerClass,
  fieldCorners,
  fieldDrawn,
  fieldEdgeClass,
  fieldEdgeThickness,
  fieldEdgeWidths,
  fieldFocusEdge,
  fieldFocusTone,
  type FieldLook,
  fieldRestEdge,
  fieldRing,
  fieldShade,
  wellEdgeClasses,
} from "./field-edge";
import { inkClass, lookClasses, PLACEHOLDER_ALPHA } from "./look";
import { cssMotion } from "./motion";
import { type Live, pointer, read } from "./utils";

/**
 * A field's fade while it cannot be used, as a class: none where the theme turns the box over to
 * its disabled brushes (`feedback.disabled.replaceFace`), where the box itself is the mark.
 */
export function fieldDisabledClass(): string {
  return feedback.disabled.replaceFace ? "" : disabledClass();
}

/**
 * Whether a picker's trigger rests as a standard button (`field.trigger`); a terminal keeps its box.
 * Only `default` follows the theme there: `soft` and `ghost` draw as `Input`'s in every theme.
 */
export function triggerIsButton(variant: FieldVariant = "default"): boolean {
  return !terminal && variant === "default" && control("field").trigger === "button";
}

/** The states a picker's trigger is drawn in. */
interface TriggerState {
  disabled?: Live<boolean | undefined>;
  invalid?: Live<boolean | undefined>;
}

/**
 * The standard button's resting box, for a trigger that rests as one: the raised control face
 * with its edge (`face.raised`) and the control's corners. Disabled, the theme's own disabled box
 * takes the face's and the edge's place where it states one; invalid, the edge is the danger tone.
 */
export function buttonTriggerFace(state: TriggerState = {}): ViewStyle {
  const replaced = read(state.disabled) && feedback.disabled.replaceFace;
  return {
    borderWidth: stroke.control,
    ...rounded(shape.control),
    ...(replaced ? feedback.disabled.style : controlFace("raised").style),
    ...(read(state.invalid) ? buttonTriggerEdge(colors.destructive) : {}),
  };
}

/** Whether a field draws a uniform non-zero edge across all four sides (not split-edge or borderless). */
function fieldHasUniformEdge(field: FieldLook): boolean {
  const look = fieldDrawn(field);
  if (look.width === 0) return false;
  return (look.sideColor ?? look.bottomColor) === look.bottomColor;
}

/**
 * What a picker's trigger adds while its list is open: `default` lights its edge, `soft` keeps the
 * hover fill, `ghost` stays quiet, and so does one that rests as a button, is disabled or invalid.
 */
export function triggerOpenStyle(
  variant: FieldVariant,
  state: TriggerState = {},
): ViewStyle | undefined {
  if (triggerIsButton(variant) || read(state.disabled) || read(state.invalid)) return undefined;
  if (variant === "ghost") return undefined;
  const drawn = fieldDrawn(control("field"));
  if (variant === "soft") {
    return drawn.softHoverFace ? { backgroundColor: drawn.softHoverFace } : undefined;
  }
  return fieldHasUniformEdge(drawn) && drawn.hoverEdge !== null
    ? { borderColor: drawn.hoverEdge }
    : undefined;
}

/** One color on every side of a button trigger, over an edge that carries a bevel line: the line goes. */
export function buttonTriggerEdge(color: string): ViewStyle {
  return {
    borderColor: color,
    borderTopColor: color,
    borderRightColor: color,
    borderBottomColor: color,
    borderLeftColor: color,
    boxShadow: "none",
  };
}

// `fieldLook` is the well; the recipe is `control("field")`.

/** A field's size: the button scale's three steps, `md` the middle. */
export type FieldSize = "sm" | "md" | "lg";

/** A field's height, text size, resting line height and side padding. */
export interface FieldSizeMetrics {
  readonly height: number;
  readonly font: number;
  readonly lineHeight: number;
  readonly pad: number;
}

const fieldSizes: Record<FieldSize, FieldSizeMetrics> = {
  sm: {
    get height() {
      return terminal ? 3 * TERMINAL_ROW : controlHeight.sm;
    },
    get font() {
      return terminal ? 13 : font.size("detail");
    },
    get lineHeight() {
      return font.lineHeight("detail");
    },
    // density: the field's own side padding, one step under `md`; no `metrics` step is
    // 8/12 (`control.padding` is 8/8).
    pad: terminal ? 2 * TERMINAL_COLUMN - 1 : pointer ? 8 : 12,
  },
  md: {
    get height() {
      return terminal ? 3 * TERMINAL_ROW : controlHeight.md;
    },
    get font() {
      return terminal ? 13 : font.size("label");
    },
    get lineHeight() {
      return font.lineHeight("label");
    },
    // density: NSH Gallery's field text, 10 points in with a pointer and 14 on touch; no
    // `metrics.control` padding is 10/14.
    pad: terminal ? 2 * TERMINAL_COLUMN - 1 : pointer ? 10 : 14,
  },
  lg: {
    get height() {
      return terminal ? 3 * TERMINAL_ROW : controlHeight.lg;
    },
    get font() {
      return terminal ? 13 : font.size("title");
    },
    get lineHeight() {
      return font.lineHeight("title");
    },
    // density: a roomier field, 12 points in with a pointer and 16 on touch.
    pad: terminal ? 2 * TERMINAL_COLUMN - 1 : pointer ? 12 : 16,
  },
};

/**
 * A text field's metrics at `size`: the theme's control height at that step (`controlHeight.sm`,
 * `.md` or `.lg` — the same step a `Button` of that size draws), the type role and the side
 * padding. Shared by every field and picker trigger. In the terminal a field is three rows (its
 * border's and the text's), the text one Cell inside the border's own column.
 */
export function fieldSize(size: FieldSize = "md"): FieldSizeMetrics {
  return fieldSizes[size];
}

/**
 * How much more (or less) side room a field at `size` keeps than at `md`: what a part with
 * an inset of its own (a trigger's title, kept over its popup's rows; a joined field's text) adds
 * to it, so each step keeps `md`'s alignment.
 */
export function fieldPadStep(size: FieldSize = "md"): number {
  return fieldSize(size).pad - fieldSize().pad;
}

/** A field's variants: `default` the field's fill and edge, `soft` a faint fill without a resting edge, `ghost` neither until the keys are in it. */
export type FieldVariant = "default" | "soft" | "ghost";

/** Options of `fieldLook` and `inputLook`. */
export interface FieldLookOptions {
  /**
   * `default`: the field's fill and edge. `soft`: the theme's faint fill and no resting edge,
   * hover deepening the fill, the focus edge kept without a focus fill (a search field, a
   * toolbar filter); invalid still draws its edge and disabled only fades. `ghost`: nothing at rest — no fill, no
   * edge — with the text and the placeholder as they are and the focus ring kept (a title that
   * turns into a field); disabled and invalid still show.
   */
  variant?: Live<FieldVariant | undefined>;
  /** Edged in the danger tone, its focus edge too. */
  invalid?: Live<boolean>;
  /** Read-only: lies flat (no recess) on a quieter edge. */
  readOnly?: Live<boolean>;
  /** Disabled: flat on the quieter edge, as read-only; the disabled class dims it. */
  disabled?: Live<boolean>;
  /** Focused: locks the focus ground and edge/ring and suppresses the hover. */
  focused?: Live<boolean>;
  /**
   * A control inside the well has the keys: no hover where the theme states a hover ground, since
   * nsh ranks a view's hover over its focus-within and the hover would cover the focused ground.
   */
  hasKeys?: Live<boolean>;
  /** Several lines: the content starts at the top, in a box at least one line tall. */
  multiline?: Live<boolean>;
  /** The field's step: `sm`, `md` or `lg`. */
  size?: Live<FieldSize | undefined>;
  /**
   * The state the well's edge answers: `focus` where the well itself takes the keys (a lone input,
   * a date field), `focus-within` (the default) around the control that has them (a group, a
   * number field's frame).
   */
  focusState?: EdgeFocus;
  /** Layout over the look (a width, a height, a margin; on an input its text too), or a function reading it. */
  style?: Live<InputStyle>;
}

/** Resolved boolean state flags of `FieldLookOptions`. */
function fieldFlags(o: FieldLookOptions | undefined) {
  const variant = read(o?.variant) ?? "default";
  const ghost = variant === "ghost";
  const soft = variant === "soft";
  const disabled = !!read(o?.disabled);
  const invalid = !disabled && !!read(o?.invalid);
  const readOnly = !!read(o?.readOnly);
  const flat = readOnly || disabled;
  const focused = !!read(o?.focused);
  return { invalid, ghost, soft, disabled, flat, focused };
}

/**
 * A field's edge in terminal mode: the danger tone while invalid, the line while read-only or
 * disabled, and transparent while `ghost` or painted by `field.disabled.face`.
 */
function fieldEdge(o: FieldLookOptions | undefined): string {
  const { invalid, ghost, soft, disabled, flat } = fieldFlags(o);
  if (invalid) return wellEdgeClasses({ rest: "border-destructive", invalid });
  if (ghost || (soft && (disabled || !flat)))
    return wellEdgeClasses({ rest: "border-transparent" });
  if (disabled && feedback.disabled.replaceFace) {
    return wellEdgeClasses({ rest: "border-transparent" });
  }
  return flat
    ? wellEdgeClasses({ rest: "border-line" })
    : wellEdgeClasses({ rest: "border-input", hover: true });
}

/** A field with the keys: the theme's focus ground (ghost and soft keep their resting fill) and focus edge. */
function fieldFocus(o: FieldLookOptions | undefined): ViewStyle {
  const { invalid, ghost, soft } = fieldFlags(o);
  const field = fieldDrawn(control("field"));
  const tone = fieldFocusTone(field, invalid);
  if (terminal) return { borderColor: tone };
  return { ...(ghost || soft ? {} : fieldFocusFace(field)), ...fieldFocusEdge(field, tone) };
}

/**
 * The well's frame without its row layout or the caller's style: corners, edge, face, rest edge,
 * focus ring and inset shade. `fieldLook` adds the row; `inputLook` spreads this under the text.
 */
export function fieldFrame(o: FieldLookOptions | undefined): ViewStyle {
  const { invalid, ghost, soft, disabled, flat, focused } = fieldFlags(o);
  const field = fieldDrawn(control("field"));
  // A theme that states the ground a field that cannot be used turns over to draws the whole box in
  // it (edge and all) rather than fading it, as WinUI's disabled brushes do.
  const off = !ghost && disabled ? disabledFace() : null;
  const face = ghost
    ? { backgroundColor: "transparent" }
    : soft
      ? { backgroundColor: field.softFace }
      : { backgroundColor: field.face };
  // Recessed while editable; a read-only, disabled, soft or ghost field lies flat. Under the focus,
  // whose ring or line takes the shadow over.
  const shade = off || flat || ghost || soft ? undefined : field.shadow;
  const restEdge: ViewStyle =
    field.width === 0 || off
      ? fieldShade(shade)
      : invalid
        ? { borderColor: colors.destructive, ...fieldShade(shade) }
        : ghost
          ? { borderColor: "transparent" }
          : soft && (disabled || !flat)
            ? { borderColor: "transparent" }
            : flat
              ? { borderColor: colors.line }
              : fieldRestEdge(field, shade);
  const tone = fieldFocusTone(field, invalid);
  const ringInit: ViewStyle = terminal
    ? {}
    : invalid && field.width === 0 && !focused
      ? // No edge to turn red: the error wears the focus edge, in the danger tone.
        fieldFocusEdge(field, tone)
      : field.focusLine
        ? { outlineStyle: "none", outlineWidth: 0 }
        : focused
          ? {}
          : fieldRing(field, tone);
  return {
    ...fieldCorners(field),
    ...fieldEdgeWidths(field),
    ...(off ?? face),
    ...restEdge,
    ...ringInit,
    transitionProperty: reduceMotion()
      ? "none"
      : field.hoverFace || field.focusFace || (soft && field.softHoverFace)
        ? "border-color, background-color, opacity"
        : "border-color, opacity",
    ...cssMotion(motion.instant),
  };
}

/**
 * The well around a field's input (and its prefix, suffix, icons): `class` and `style` on the
 * view holding them, the states in the class string: the face, edge, corners and edge widths at
 * rest, the theme's focus ground and edge under `focusState`, the fade under `disabled` (no fade
 * where the theme turns the box over to its disabled brushes), and the app's `class` after them
 * overrides all three.
 *
 * The hover fill and edge are `hover:` classes, so an app's `class` restyles them too. `style` keeps
 * only what a class cannot say: the shade the
 * field lies in, the ring's own outline (a nearly transparent outline at rest, lit under
 * `focusStyle`/`focusWithinStyle`), the transition, layout and the caller's `style`.
 */
export function fieldLook(o?: FieldLookOptions) {
  const state: EdgeFocus = o?.focusState ?? "focus-within";
  // The focus edge's remainder: the same style whether the ring follows the field or what is in it.
  const focusRest = (): ViewStyle =>
    terminal ? fieldFocus(o) : (lookClasses(fieldFocus(o), state).rest ?? {});
  // The hover fill and edge: none while the field has the keys, is invalid, ghost, disabled or flat;
  // a soft field deepens its own fill and never draws an edge.
  const hover = (): ViewStyle | undefined => {
    const { invalid, ghost, soft, disabled, flat, focused } = fieldFlags(o);
    if (focused || invalid || ghost || disabled || flat) return undefined;
    const field = fieldDrawn(control("field"));
    if (soft) {
      if (!field.softHoverFace || read(o?.hasKeys)) return undefined;
      return { backgroundColor: field.softHoverFace };
    }
    const { hoverFace } = field;
    if (hoverFace && read(o?.hasKeys)) return undefined;
    const edge =
      fieldHasUniformEdge(field) && field.hoverEdge !== null
        ? { borderColor: field.hoverEdge }
        : undefined;
    if (!hoverFace) return edge;
    return { backgroundColor: hoverFace, ...edge };
  };
  return {
    get class(): string {
      const frame = terminal ? fieldEdge(o) : lookClasses(fieldFrame(o)).class;
      // In the terminal the edge classes (`fieldEdge`) already carry the focus edge and its line.
      const focus = terminal ? "" : lookClasses(fieldFocus(o), state).class;
      return [frame, lookClasses(hover(), "hover").class, focus, fieldDisabledClass()]
        .filter(Boolean)
        .join(" ");
    },
    get style(): InputStyle {
      return {
        flexDirection: "row",
        alignItems: read(o?.multiline) ? "flex-start" : "center",
        ...(terminal ? fieldFrame(o) : lookClasses(fieldFrame(o)).rest),
        ...read(o?.style),
      };
    },
    get hoverStyle(): ViewStyle | undefined {
      return lookClasses(hover()).rest;
    },
    get focusStyle(): ViewStyle {
      return focusRest();
    },
    get focusWithinStyle(): ViewStyle {
      return focusRest();
    },
    get focusVisibleStyle(): ViewStyle {
      return focusRest();
    },
  };
}

/** Options of `fieldText`. */
export interface FieldTextOptions {
  /** Several lines: a least height and the padding above and below instead of a set height. */
  multiline?: boolean;
  /** The field's step: `sm`, `md` or `lg`. */
  size?: FieldSize;
  /** Inside a `fieldLook` well, whose 1-point edge is part of the field's height: the text is that much shorter, so the
   * whole field is as tall as a lone input, a select or a number input. */
  inWell?: boolean;
  /** Disabled: takes the ink of the theme's disabled field, where it states one. */
  disabled?: boolean;
}

/**
 * The look of a software keyboard over a field: the theme's appearance, so a light app never raises
 * a dark keyboard. Read where the field is drawn, so a theme switch (or the system's light and
 * dark) redraws it. iOS only: Android's keyboards follow the system's theme, and the desktops show
 * none.
 */
export function keyboardAppearance(): KeyboardAppearance {
  return isDark() ? "dark" : "light";
}

/**
 * A field's text colour as a class (`text-[…]`), for a host that draws its own text: the field's
 * foreground, or the ink of the theme's disabled box where the theme draws one (a disabled field
 * drawn over to that box takes its ink, not a fade). Kept out of `fieldText`'s style so an app's
 * `class` after it restyles the ink.
 */
export function fieldTextClass(o?: FieldTextOptions): string {
  const ink = o?.disabled && feedback.disabled.replaceFace ? feedback.disabled.ink : null;
  return inkClass(ink ?? colors.foreground);
}

/**
 * An input's text in a field: the field's size and padding, the placeholder in the muted colour
 * a step quieter (`PLACEHOLDER_ALPHA`), the caret and selection in the accent. Call it where the style is
 * read, so it follows the theme. The ink is `fieldTextClass`, a class on the same node.
 */
export function fieldText(o?: FieldTextOptions): InputStyle {
  const field = fieldDrawn(control("field"));
  const size = fieldSize(o?.size);
  // The well's edge above and below (0, 1, or 2 points depending on the theme's edges).
  const edge = o?.inWell && !terminal ? fieldEdgeThickness(field) : 0;
  const box = terminal
    ? o?.multiline
      ? {
          minHeight: 3 * TERMINAL_ROW,
          paddingTop: TERMINAL_ROW - 1,
          paddingBottom: TERMINAL_ROW - 1,
        }
      : { height: 3 * TERMINAL_ROW }
    : o?.multiline
      ? pointer
        ? {
            minHeight: size.height - edge,
            // density: NSH Gallery's multiline room, 7 points above and below with a pointer (a
            // field's text sits 10 in).
            paddingTop: 7 - edge / 2,
            paddingBottom: 7 - edge / 2,
          }
        : {
            minHeight: size.height - edge,
            // density: 13 points above and below on touch, under a field's 14-point text room.
            paddingTop: 13 - edge / 2,
            paddingBottom: 13 - edge / 2,
          }
      : { minHeight: size.height - edge };
  return {
    flex: 1,
    paddingHorizontal: size.pad,
    fontSize: size.font,
    placeholderColor: alpha(colors.mutedForeground, PLACEHOLDER_ALPHA),
    caretColor: colors.primaryLine,
    selectionColor: colors.primaryLine,
    // The text starts where the writing direction does: a right-to-left app types from the right.
    // The hosts align a field's text to the left unless told otherwise.
    textAlign: "start",
    ...box,
  };
}

/**
 * A time field's well, the same one in `TimeField` and in the date picker's time row: a number input's frame, the
 * field's segments inside. Its corners and edge are the theme's, so read it where it is used: the theme changes at
 * runtime. The ground is the date picker's own style (`timeFieldGround`).
 */
export function timeFieldClass(size: FieldSize = "md"): string {
  const field = control("field");
  const metrics = fieldSize(size);
  return [
    // density: the terminal's is one character row, two columns in; elsewhere the field's height,
    // and NSH Gallery's time well inset (8 points with a pointer, 12 on touch) moved by the step.
    terminal
      ? "h-4 px-2"
      : `min-h-[${metrics.height}px] px-[${(pointer ? 8 : 12) + fieldPadStep(size)}px]`,
    fieldCornerClass(field),
    "items-center",
    fieldEdgeClass(field),
    wellEdgeClasses({ rest: "border-input", hover: true, hoverVariant: "enabled:hover" }),
  ].join(" ");
}

/** The ground a field turns over to while it has the keys, where the theme states one. */
function fieldFocusFace(field: FieldLook): ViewStyle {
  const { focusFace } = fieldDrawn(field);
  return focusFace ? { backgroundColor: focusFace } : {};
}
