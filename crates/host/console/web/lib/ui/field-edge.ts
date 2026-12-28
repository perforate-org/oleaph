// A field's corners, edge, tone and focus ring.

import type { ViewStyle } from "nsh";

import {
  alpha,
  colors,
  control,
  cornerCurve,
  feedback,
  type FocusRingValues,
  type ResolvedControlMap,
  shape,
  stroke,
  terminal,
} from "./theme";
import { focusRingClass, type FocusTone } from "./feedback";
import { arbitraryValue, lookClasses } from "./look";
import { motionClass } from "./motion";

/** A field's resolved frame (`control("field")`). */
export type FieldLook = ResolvedControlMap["field"];

/**
 * The frame a field draws, as the platform reads it: the theme's, or the terminal's box — a shell's
 * fields are its own grid's, whatever the theme says.
 */
export function fieldDrawn(field: FieldLook): FieldLook {
  if (!terminal) return field;
  return {
    ...field,
    edges: "all",
    width: stroke.control,
    radius: shape.control,
    bottomRadius: shape.control,
    sideColor: colors.input,
    bottomColor: colors.input,
    hoverFace: null,
    hoverEdge: colors.mutedForeground,
    focusFace: null,
  };
}

/**
 * A field's corners: the sides' corner and the bottom's, which differ where the theme draws a line
 * (an underline keeps its bottom square).
 */
export function fieldCorners(field: FieldLook): ViewStyle {
  const look = fieldDrawn(field);
  if (look.radius === look.bottomRadius) {
    return { borderRadius: look.radius, ...cornerCurve };
  }
  return {
    borderTopLeftRadius: look.radius,
    borderTopRightRadius: look.radius,
    borderBottomLeftRadius: look.bottomRadius,
    borderBottomRightRadius: look.bottomRadius,
    ...cornerCurve,
  };
}

/**
 * `fieldCorners` for a frame drawn in classes: `rounded-(--radius-md)` names the control radius
 * every theme's field corner names, and a class's corner is a circular one, the curve those frames
 * already draw. The bottom stays square where the theme draws a line under the text.
 */
export function fieldCornerClass(field: FieldLook): string {
  return fieldDrawn(field).bottomRadius === 0 ? "rounded-t-(--radius-md)" : "rounded-(--radius-md)";
}

/** A field's edge widths: every side, its bottom edge alone for a line, or none when borderless. */
export function fieldEdgeWidths(field: FieldLook): ViewStyle {
  const look = fieldDrawn(field);
  const width = look.width;
  if (width === 0) return { borderWidth: 0 };
  return look.edges === "bottom"
    ? { borderTopWidth: 0, borderLeftWidth: 0, borderRightWidth: 0, borderBottomWidth: width }
    : { borderWidth: width };
}

/** `fieldEdgeWidths` for a frame drawn in classes: the theme's field edge width on every side, on
 * its bottom edge alone for a line, or empty when borderless. */
export function fieldEdgeClass(field: FieldLook): string {
  const look = fieldDrawn(field);
  if (look.width === 0) return "";
  return look.edges === "bottom"
    ? lookClasses({ borderBottomWidth: look.width }).class
    : lookClasses({ borderWidth: look.width }).class;
}

/** Total vertical edge thickness in points (both top and bottom, bottom alone, or 0 when borderless). */
export function fieldEdgeThickness(field: FieldLook): number {
  const look = fieldDrawn(field);
  if (look.width === 0) return 0;
  return look.width * (look.edges === "bottom" ? 1 : 2);
}

type Shadow = ViewStyle["boxShadow"];

/** The shadow a field rests in, as a style: nothing for none. */
export function fieldShade(shade?: Shadow): ViewStyle {
  return shade === undefined || shade === "none" ? {} : { boxShadow: shade };
}

/**
 * A field's edge at rest, in `style`, over `shade` (the shadow the field rests in): one
 * `borderColor` on every side, so a caller's `borderColor` reaches them all; where the theme
 * draws an underline apart from the sides, the bottom takes its own color.
 */
export function fieldRestEdge(field: FieldLook, shade?: Shadow): ViewStyle {
  const look = fieldDrawn(field);
  if (look.width === 0) return fieldShade(shade);
  const side = look.sideColor ?? look.bottomColor;
  return side === look.bottomColor
    ? { borderColor: side, ...fieldShade(shade) }
    : { borderColor: side, borderBottomColor: look.bottomColor, ...fieldShade(shade) };
}

/**
 * A field's ring, invisible until a state lights it (`fieldFocusEdge`), at the size it lights up in.
 */
export function fieldRing(field: FieldLook, tone: string): ViewStyle {
  const { width, offset } = fieldRingValues(field);
  return {
    // No ring drawn at rest: a solid one would show the 100% `currentcolor` it starts from while the
    // frame's colour transition runs on mount. The width, offset and a near-zero tone stay, so focus
    // only turns the style on and the colour fades in from the ring's hue.
    outlineStyle: "none",
    outlineWidth: width,
    outlineOffset: offset,
    outlineColor: alpha(tone, 0.004),
  };
}

/** The state a field's edge answers: `focus` on the well itself, `focus-within` around it, `focus-visible` for a keyboard-only trigger. */
export type EdgeFocus = "focus" | "focus-within" | "focus-visible";

/**
 * The line a field draws with the keys, `field.focus.width` wide, as classes: each size written
 * whole, so no class is ever assembled from a number. The scales state 3; WinUI's and M3's 2 are
 * the other step, and a theme that states anything else is a theme bug.
 */
const focusLine = {
  focus: {
    1: "focus:border-b-[1px]",
    2: "focus:border-b-[2px]",
    3: "focus:border-b-[3px]",
  },
  "focus-within": {
    1: "focus-within:border-b-[1px]",
    2: "focus-within:border-b-[2px]",
    3: "focus-within:border-b-[3px]",
  },
  "focus-visible": {
    1: "focus-visible:border-b-[1px]",
    2: "focus-visible:border-b-[2px]",
    3: "focus-visible:border-b-[3px]",
  },
} as const;

/** The line class a state draws: `field.focus.width` wide, never assembled. */
function fieldFocusLine(state: EdgeFocus): string {
  const width = fieldDrawn(control("field")).focusWidth;
  const line = focusLine[state][width as 1 | 2 | 3];
  if (line === undefined) {
    throw new Error(
      `the theme's \`field.focus.width\` slot is ${width} points; a line is 1, 2 or 3`,
    );
  }
  return line;
}

/**
 * The role a field's focus draws in: `destructive` when invalid, else the theme's
 * `field.focus.color` — the caret's `primary-line`, or the controls' `ring`.
 */
function fieldFocusRole(field: FieldLook, invalid = false): FocusTone {
  return invalid ? "destructive" : field.focusColor;
}

/** `fieldFocusRole` as a colour. */
export function fieldFocusTone(field: FieldLook, invalid = false): string {
  const role = fieldFocusRole(field, invalid);
  return role === "primary-line" ? colors.primaryLine : colors[role];
}

/**
 * The ring a field draws with the keys (`field.focus.shape`): the theme's own; a halo `focus.width`
 * wide against the edge; or an outline two control strokes wide, one stroke inside the edge, both
 * read from `stroke.control` rather than written as a number.
 */
function fieldRingValues(field: FieldLook): FocusRingValues {
  if (field.focusShape === "ring") return feedback.focus;
  if (field.focusShape === "halo") return { style: "halo", width: field.focusWidth, offset: 0 };
  return { style: "outline", width: 2 * stroke.control, offset: -stroke.control };
}

/**
 * A field's edge with the keys, in `style`, in `tone`: the border and the ring together, or for a
 * field whose focus is a line, its bottom edge in `tone`, `focus.width` wide, and no ring.
 */
export function fieldFocusEdge(field: FieldLook, tone: string): ViewStyle {
  const look = fieldDrawn(field);
  if (look.focusLine) {
    return {
      outlineStyle: "none",
      outlineWidth: 0,
      borderBottomColor: tone,
      borderBottomWidth: look.focusWidth,
    };
  }
  const values = fieldRingValues(look);
  if (look.focusShape === "edge") {
    return {
      outlineStyle: "solid",
      outlineWidth: values.width,
      outlineOffset: values.offset,
      outlineColor: tone,
      ...(look.width > 0 ? { borderColor: tone } : {}),
    };
  }
  const ring = feedback.focusRing({ ink: tone, values });
  return look.width > 0 ? ring : { ...ring, borderColor: undefined };
}

/** Options of `wellEdgeClasses`. */
interface EdgeOptions {
  /** The edge at rest: a border color class (`border-input`). */
  rest: string;
  /** Draw the edge under the pointer (`field.hover.edge`); none for a field that takes no hover. */
  hover?: boolean;
  /** The variant the hover takes (`hover`, `enabled:hover`). */
  hoverVariant?: string;
  /** The danger tone on the edge and the focus, instead of the theme's. */
  invalid?: boolean;
  /**
   * `focus:` for a well that has the keys itself, `focus-within:` (the default) for one around what has them.
   */
  focus?: EdgeFocus;
}

const FOCUS_CLASSES = {
  focus: {
    border: {
      "primary-line": "focus:border-primary-line",
      ring: "focus:border-ring",
      destructive: "focus:border-destructive",
    },
    bottom: {
      "primary-line": "focus:border-b-primary-line",
      ring: "focus:border-b-ring",
      destructive: "focus:border-b-destructive",
    },
    hoverBorder: {
      hover: {
        "primary-line": "hover:focus:border-primary-line",
        ring: "hover:focus:border-ring",
        destructive: "hover:focus:border-destructive",
      },
      "enabled:hover": {
        "primary-line": "enabled:hover:focus:border-primary-line",
        ring: "enabled:hover:focus:border-ring",
        destructive: "enabled:hover:focus:border-destructive",
      },
    },
    hoverBottom: {
      hover: {
        "primary-line": "hover:focus:border-b-primary-line",
        ring: "hover:focus:border-b-ring",
        destructive: "hover:focus:border-b-destructive",
      },
      "enabled:hover": {
        "primary-line": "enabled:hover:focus:border-b-primary-line",
        ring: "enabled:hover:focus:border-b-ring",
        destructive: "enabled:hover:focus:border-b-destructive",
      },
    },
  },
  "focus-within": {
    border: {
      "primary-line": "focus-within:border-primary-line",
      ring: "focus-within:border-ring",
      destructive: "focus-within:border-destructive",
    },
    bottom: {
      "primary-line": "focus-within:border-b-primary-line",
      ring: "focus-within:border-b-ring",
      destructive: "focus-within:border-b-destructive",
    },
    hoverBorder: {
      hover: {
        "primary-line": "hover:focus-within:border-primary-line",
        ring: "hover:focus-within:border-ring",
        destructive: "hover:focus-within:border-destructive",
      },
      "enabled:hover": {
        "primary-line": "enabled:hover:focus-within:border-primary-line",
        ring: "enabled:hover:focus-within:border-ring",
        destructive: "enabled:hover:focus-within:border-destructive",
      },
    },
    hoverBottom: {
      hover: {
        "primary-line": "hover:focus-within:border-b-primary-line",
        ring: "hover:focus-within:border-b-ring",
        destructive: "hover:focus-within:border-b-destructive",
      },
      "enabled:hover": {
        "primary-line": "enabled:hover:focus-within:border-b-primary-line",
        ring: "enabled:hover:focus-within:border-b-ring",
        destructive: "enabled:hover:focus-within:border-b-destructive",
      },
    },
  },
  "focus-visible": {
    border: {
      "primary-line": "focus-visible:border-primary-line",
      ring: "focus-visible:border-ring",
      destructive: "focus-visible:border-destructive",
    },
    bottom: {
      "primary-line": "focus-visible:border-b-primary-line",
      ring: "focus-visible:border-b-ring",
      destructive: "focus-visible:border-b-destructive",
    },
    hoverBorder: {
      hover: {
        "primary-line": "hover:focus-visible:border-primary-line",
        ring: "hover:focus-visible:border-ring",
        destructive: "hover:focus-visible:border-destructive",
      },
      "enabled:hover": {
        "primary-line": "enabled:hover:focus-visible:border-primary-line",
        ring: "enabled:hover:focus-visible:border-ring",
        destructive: "enabled:hover:focus-visible:border-destructive",
      },
    },
    hoverBottom: {
      hover: {
        "primary-line": "hover:focus-visible:border-b-primary-line",
        ring: "hover:focus-visible:border-b-ring",
        destructive: "hover:focus-visible:border-b-destructive",
      },
      "enabled:hover": {
        "primary-line": "enabled:hover:focus-visible:border-b-primary-line",
        ring: "enabled:hover:focus-visible:border-b-ring",
        destructive: "enabled:hover:focus-visible:border-b-destructive",
      },
    },
  },
} as const;

/** The field's hover edge as a static Tailwind class; `""` where the theme draws none. */
function fieldHoverEdgeClass(variant: "hover" | "enabled:hover" | "" = "hover"): string {
  const color = control("field").hoverEdge;
  if (color === null) return "";
  const prefix = variant === "" ? "" : `${variant}:`;
  return `${prefix}border-[color:${arbitraryValue(color)}]`;
}

/**
 * A well's edge as static Tailwind classes: used by terminal fields and class-based wells
 * (`NumberInput`, `timeFieldClass`). Keeps literal class names for Tailwind scanning.
 */
export function wellEdgeClasses(o: EdgeOptions): string {
  const focus = o.focus ?? "focus-within";
  const hover = o.hoverVariant === "enabled:hover" ? "enabled:hover" : "hover";
  const classes = FOCUS_CLASSES[focus];
  const drawn = fieldDrawn(control("field"));
  const split = drawn.sideColor !== null && drawn.sideColor !== drawn.bottomColor;
  // The theme's own edge: the sides' class where they are drawn, else the bottom's.
  const sides = drawn.edges === "all" ? drawn.sideClass : drawn.bottomClass;
  const own = o.rest === "border-input";
  const line = drawn.focusLine;
  const borderless = drawn.width === 0;
  const tone = fieldFocusRole(drawn, o.invalid);
  const hoverEdge = own && (split || borderless) ? false : o.hover === true;
  // A field whose sides and bottom differ keeps both: the side color all round, the bottom's over it.
  const restClass =
    borderless && own ? "" : own ? (split ? `${sides} ${drawn.bottomClass}` : sides) : o.rest;
  const focusEdge = line ? classes.bottom[tone] : classes.border[tone];
  const hoverFocusEdge = line ? classes.hoverBottom[hover][tone] : classes.hoverBorder[hover][tone];
  const ring =
    terminal || line
      ? ""
      : focusRingClass(focus, {
          tone,
          values: fieldRingValues(drawn),
          rest: true,
        });
  const hoverClass = fieldHoverEdgeClass(hover);
  if (borderless && o.invalid) {
    // No edge to turn red: the error wears the focus edge at rest, in the danger tone.
    const { class: error } = lookClasses(fieldFocusEdge(drawn, colors.destructive));
    return [
      error,
      line ? "" : focusRingClass(focus, { tone, values: fieldRingValues(drawn) }),
      motionClass("colors"),
    ]
      .filter(Boolean)
      .join(" ");
  }
  return [
    restClass,
    hoverEdge && hoverClass ? `${hoverClass} ${borderless ? "" : hoverFocusEdge}`.trim() : "",
    borderless ? "" : focusEdge,
    line ? fieldFocusLine(focus) : "",
    ring,
    motionClass("colors"),
  ]
    .filter(Boolean)
    .join(" ");
}
