/**
 * Shape, type, stroke and dimension metrics read from the active spec and `theme.json`.
 */
import { pixelRatio, type TextStyle, type ViewStyle } from "nsh";

import { SHARED_TYPE_SCALE } from "../schema";
import type { SlotCorner, TypeRole } from "../spec";
import { colors, readNumberToken, readToken } from "./colors";
import {
  activeSpec,
  cache,
  readTiered,
  terminal,
  TERMINAL_COLUMN,
  TERMINAL_ROW,
  tier,
} from "./state";

/**
 * The library's capsule marker: a radius this large draws a full capsule (`"full"` in a control
 * slot). Styles state their corners in points; nothing here reads them back.
 */
export const CAPSULE_RADIUS = 999;

/** Corner radii by layer, read reactively from `theme.json` + active `ThemeSpec`. */
export const shape = {
  get control(): number {
    return readToken("radius-md") as number;
  },
  get container(): number {
    return readToken("radius-lg") as number;
  },
  get modal(): number {
    return readToken("radius-xl") as number;
  },
  get curve(): "continuous" | "circular" {
    return activeSpec().tokens.radius.curve;
  },
};

/** Border curve matching active theme (`"continuous"` or `"circular"`). */
export const cornerCurve: ViewStyle = {
  get borderCurve() {
    return shape.curve;
  },
};

/** Concentric rounded border radius (`Math.max(radius - inset, 0)`). */
export function rounded(radius: number, inset = 0): ViewStyle {
  return { borderRadius: Math.max(radius - inset, 0), ...cornerCurve };
}

export function resolveCorner(raw: SlotCorner): number {
  if (raw === "full") return CAPSULE_RADIUS;
  if (raw === "container") return shape.container;
  if (raw === "control") return shape.control;
  return raw;
}

/** Button corner radius for `"sm" | "md" | "lg"` at current tier. */
export function buttonCorner(size: "sm" | "md" | "lg"): number {
  return resolveCorner(readTiered(activeSpec().controls.button.corner[size]));
}

/**
 * A stroke's width in points, on whole device pixels: a line the theme states under a point is the
 * thinnest a screen draws, so it is exactly one device pixel at any density (`1 / pixelRatio()`);
 * one point and wider round to the nearest whole device pixel, never below one. A stated `0` stays
 * `0` (the slot draws no stroke).
 */
export function snapStroke(points: number): number {
  if (!(points > 0)) return 0;
  const ratio = pixelRatio();
  if (points < 1) return 1 / ratio;
  return Math.max(1, Math.round(points * ratio)) / ratio;
}

const tierName = (name: string) => (tier === "touch" ? `${name}-touch` : name);

function memoMetric<T>(key: string, build: () => T): T {
  const m = cache();
  const cached = m.metrics.get(key);
  if (cached !== undefined) return cached as T;
  const value = build();
  m.metrics.set(key, value);
  return value;
}

/** Stroke widths in points: `hairline`, the thinnest line, and `control`, a control's edge. */
export const stroke = {
  get hairline() {
    return snapStroke(readNumberToken("stroke-hairline", activeSpec().metrics.stroke.hairline));
  },
  get control() {
    return snapStroke(readNumberToken("stroke-control", activeSpec().metrics.stroke.control));
  },
};

/** Every height a control draws in the terminal: one character row. */
const TERMINAL_HEIGHTS = Object.freeze({ sm: TERMINAL_ROW, md: TERMINAL_ROW, lg: TERMINAL_ROW });
/** A control's padding and gap in the terminal: one character column. */
const TERMINAL_SPACING = Object.freeze({ padding: TERMINAL_COLUMN, gap: TERMINAL_COLUMN });

const heightMetrics = () =>
  memoMetric("height", () => {
    if (terminal) return TERMINAL_HEIGHTS;
    const spec = activeSpec().metrics.height[tier];
    return {
      sm: readNumberToken(tierName("height-sm"), spec.sm),
      md: readNumberToken(tierName("height-md"), spec.md),
      lg: readNumberToken(tierName("height-lg"), spec.lg),
    };
  });

const iconMetrics = () =>
  memoMetric("icon", () => {
    const spec = activeSpec().metrics.icon[tier];
    return {
      sm: readNumberToken(tierName("icon-sm"), spec.sm),
      md: readNumberToken(tierName("icon-md"), spec.md),
      lg: readNumberToken(tierName("icon-lg"), spec.lg),
    };
  });

const densityMetrics = () =>
  memoMetric("density", () => {
    const spec = activeSpec().metrics.density[tier];
    return {
      pad: readNumberToken(tierName("density-pad"), spec.pad),
      gap: readNumberToken(tierName("density-gap"), spec.gap),
    };
  });

const controlMetrics = () =>
  memoMetric("control", () => {
    if (terminal) return TERMINAL_SPACING;
    const spec = activeSpec().metrics.control[tier];
    return {
      padding: readNumberToken(tierName("control-padding"), spec.padding),
      gap: readNumberToken(tierName("control-gap"), spec.gap),
    };
  });

const itemMetrics = () =>
  memoMetric("item", () => {
    const spec = activeSpec().metrics.item[tier];
    return {
      inset: readNumberToken(tierName("item-inset"), spec.inset),
      pad: readNumberToken(tierName("item-pad"), spec.pad),
      bleed: readNumberToken(tierName("item-bleed"), spec.bleed),
    };
  });

const hitMetric = () => readNumberToken(tierName("hit"), activeSpec().metrics.hit[tier]);

/**
 * Control heights by size (`sm`, `md`, `lg`). The active tier's heights, or one character row in
 * the terminal (`TERMINAL_ROW`).
 */
export const controlHeight = {
  get sm() {
    return heightMetrics().sm;
  },
  get md() {
    return heightMetrics().md;
  },
  get lg() {
    return heightMetrics().lg;
  },
};

/** Icon sizes by size (`sm`, `md`, `lg`) at active tier. */
export const iconSize = {
  get sm() {
    return iconMetrics().sm;
  },
  get md() {
    return iconMetrics().md;
  },
  get lg() {
    return iconMetrics().lg;
  },
};

/** Minimum touch/pointer hit target size at active tier. */
export const hitTarget = (): number => hitMetric();

const typeSizeName = (role: TypeRole) => (tier === "touch" ? `text-${role}-touch` : `text-${role}`);
const typeLineHeightName = (role: TypeRole) =>
  tier === "touch" ? `text-${role}-touch--line-height` : `text-${role}--line-height`;

/** Shared typography sizes + per-theme fontWeight/letterSpacing (`ADR 0009`). */
export const font = {
  size: (role: TypeRole) =>
    readNumberToken(typeSizeName(role), SHARED_TYPE_SCALE[role].fontSize[tier]),
  lineHeight: (role: TypeRole) =>
    readNumberToken(typeLineHeightName(role), SHARED_TYPE_SCALE[role].lineHeight[tier]),
  weight: (role: TypeRole) =>
    readNumberToken(
      `text-${role}--font-weight`,
      activeSpec().metrics.typography[role].fontWeight,
    ) as NonNullable<TextStyle["fontWeight"]>,
  letterSpacing: (role: TypeRole) =>
    readNumberToken(
      `text-${role}--letter-spacing`,
      activeSpec().metrics.typography[role].letterSpacing,
    ),
  get sans(): string {
    // NSH leaves a generic `system-ui` out of `Tokens` (the system font). Built-in
    // themes write that default; a missing token falls back.
    return (readToken("font-sans") as string | undefined) ?? "system-ui";
  },
  get mono(): string {
    return (readToken("font-mono") as string | undefined) ?? "monospace";
  },
};

/**
 * Grouped metrics namespace (`metrics.height`, `metrics.icon`, `metrics.stroke`, `metrics.font`, etc.).
 * In the terminal `height` is one character row on every step and `control` is one character column
 * of padding and gap. Other idioms return the active tier's objects unchanged.
 */
export const metrics = {
  get height() {
    return heightMetrics();
  },
  get icon() {
    return iconMetrics();
  },
  get density() {
    return densityMetrics();
  },
  get control() {
    return controlMetrics();
  },
  get item() {
    return itemMetrics();
  },
  get hit() {
    return hitMetric();
  },
  stroke,
  font,
};

/** System navigation header style across platforms. */
export const header = {
  get headerStyle() {
    return {
      backgroundColor: colors.background,
      color: colors.foreground,
      tintColor: colors.primary,
    };
  },
};
