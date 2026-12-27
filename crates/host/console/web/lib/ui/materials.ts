/**
 * The material table: three shared materials (a glass-class pair and acrylic). Themes and roles
 * name a material; a theme may override a few fields of one.
 */

import type { BackdropMaterial } from "nsh";

import type { AppTheme, GlassEffectName, Mode } from "./spec";

/** The hairline glass edge, per appearance: light hairline on light, faint white on dark. */
export const GLASS_EDGE = {
  light: "#FFFFFF99",
  dark: "#FFFFFF2E",
} as const;

/** The minimum opacity for CSS material fills on reading layers (modal, popover, toast, tooltip). */
export const MATERIAL_READ_FLOOR = { light: 0.85, dark: 0.96 } as const;

/** The minimum opacity for CSS material fills on Linux, where no blur is drawn. */
export const MATERIAL_LINUX_FLOOR = { light: 0.92, dark: 0.96 } as const;

/** The intensity every material is written for: the table's own values. */
export const DEFAULT_MATERIAL_INTENSITY = 0.5;

interface IntensityCurve {
  /** Blur's multiplier at 1; its reciprocal at 0. */
  readonly blur: number;
  /** What remains of the fill's opacity at 0. */
  readonly clearOpacity: number;
  /** What remains of the fill's transparency at 1. */
  readonly thickTransparency: number;
}

/** Glass-class materials: clear glass is told by its light. */
const GLASS_CURVE: IntensityCurve = {
  blur: 2.7,
  clearOpacity: 0.4,
  thickTransparency: 0.25,
};

/**
 * Acrylic: 1 is the thick panel a dialog wants (blur 36, light 0.88, dark 0.912), and it clears
 * toward 0 like glass but without the highlight.
 */
const ACRYLIC_CURVE: IntensityCurve = {
  blur: 1.5,
  clearOpacity: 0.4,
  thickTransparency: 0.4,
};

/** `value` within 0..1; the default for anything that is not a number. */
export function clampIntensity(value: number): number {
  return Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : DEFAULT_MATERIAL_INTENSITY;
}

const mix = (from: number, to: number, at: number) => from + (to - from) * at;
const round = (value: number) => Math.round(value * 1000) / 1000;

/** An alpha at `intensity`: less of it toward 0, less of what shows through toward 1. */
function alphaAt(alpha: number, intensity: number, curve: IntensityCurve): number {
  const at = intensity * 2 - 1;
  return round(
    at < 0
      ? alpha * mix(1, curve.clearOpacity, -at)
      : 1 - (1 - alpha) * mix(1, curve.thickTransparency, at),
  );
}

/** The multiplier a material's blur takes at `intensity`. */
function blurScale(curve: IntensityCurve, intensity: number): number {
  return curve.blur ** (intensity * 2 - 1);
}

/** The CSS rung's highlight on glass-class materials, as white alphas per appearance. */
const CSS_HIGHLIGHT = {
  /** The 135° gradient's first and last stop. */
  start: { light: 0.1, dark: 0.08 },
  end: { light: 0.04, dark: 0.03 },
  /** The line along the top. */
  top: { light: 0.5, dark: 0.2 },
} as const;

/** The CSS rung's highlight alphas for `material` in `mode`: the gradient's two stops, the top line. */
export function materialHighlight(
  material: Pick<Material, "intensity">,
  mode: Mode,
): { readonly start: number; readonly end: number; readonly top: number } {
  const at = material.intensity * 2 - 1;
  const scale = at < 0 ? mix(1, 1.4, -at) : mix(1, 0.6, at);
  return {
    start: round(CSS_HIGHLIGHT.start[mode] * scale),
    end: round(CSS_HIGHLIGHT.end[mode] * scale),
    top: round(CSS_HIGHLIGHT.top[mode] * scale),
  };
}

/** `materialHighlight` as CSS: the 135° gradient, and the inner shadow along the top. */
export function materialHighlightCss(
  material: Pick<Material, "intensity">,
  mode: Mode,
): { readonly gradient: string; readonly top: string } {
  const { start, end, top } = materialHighlight(material, mode);
  const white = (alpha: number) => `rgba(255, 255, 255, ${alpha})`;
  return {
    gradient: `linear-gradient(135deg, ${white(start)} 0%, ${white(0)} 38%, ${white(0)} 68%, ${white(end)} 100%)`,
    top: `inset 0 1px 0 ${white(top)}`,
  };
}

/** A material's platform and CSS parameters before a theme override. */
interface MaterialEntry {
  readonly glass?: GlassEffectName;
  readonly ios: BackdropMaterial;
  readonly blur: number;
  readonly saturate: number;
  readonly opacity: { readonly light: number; readonly dark: number };
}

/** The built-in material table. */
export const materials = {
  "glass-regular": {
    glass: "regular",
    ios: "regular",
    blur: 12,
    saturate: 1.33,
    opacity: { light: 0.62, dark: 0.75 },
  },
  "glass-clear": {
    glass: "clear",
    ios: "ultraThin",
    blur: 4,
    saturate: 1.25,
    opacity: { light: 0.5, dark: 0.75 },
  },
  acrylic: {
    ios: "regular",
    blur: 24,
    saturate: 1.36,
    opacity: { light: 0.7, dark: 0.78 },
  },
} as const satisfies Record<string, MaterialEntry>;

/** Every material name in the table, inferred from its keys. */
export type MaterialName = keyof typeof materials;

/** A theme's override of an existing material: top-level fields replace whole. */
export interface MaterialOverride {
  readonly blur?: number;
  readonly saturate?: number;
  readonly opacity?: { readonly light: number; readonly dark: number };
}

/** A resolved material: the table entry with its name, theme overrides and intensity applied. */
export interface Material extends MaterialEntry {
  readonly name: MaterialName;
  /** The intensity its values are at. */
  readonly intensity: number;
}

/** Merge a material patch onto a material or another override: top-level fields replace one by one. */
export function mergeMaterial<T extends MaterialOverride>(base: T, patch: MaterialOverride): T {
  const out = { ...base } as Record<string, unknown>;
  if (patch.blur !== undefined) out.blur = patch.blur;
  if (patch.saturate !== undefined) out.saturate = patch.saturate;
  if (patch.opacity !== undefined) out.opacity = patch.opacity;
  return out as T;
}

/** Whether the table defines `name`. */
export function hasMaterial(name: string): name is MaterialName {
  return Object.hasOwn(materials, name);
}

/**
 * The final intensity of a material on a surface: `global` (the app's `materialIntensity`)
 * scales a surface's own `intensity` below 0.5 and blends it toward 1 above 0.5.
 */
export function resolveMaterialIntensity(
  global: number,
  own: number = DEFAULT_MATERIAL_INTENSITY,
): number {
  return global <= 0.5 ? own * 2 * global : own + (1 - own) * (2 * global - 1);
}

const IOS_RUNGS = ["ultraThin", "thin", "regular", "thick"] as const;
type IosRung = (typeof IOS_RUNGS)[number];

/**
 * The iOS backdrop material at `intensity`: below 0.2 two steps thinner, below 0.4 one step
 * thinner, above 0.75 one step thicker, clamped to the rungs. Reading layers stay at least
 * `regular` so text keeps its ground.
 */
function iosAt(ios: BackdropMaterial, intensity: number, reading: boolean): BackdropMaterial {
  const index = IOS_RUNGS.indexOf(ios as IosRung);
  if (index < 0) return ios;
  let next = index;
  if (intensity < 0.2) next -= 2;
  else if (intensity < 0.4) next -= 1;
  else if (intensity > 0.75) next += 1;
  next = Math.max(0, Math.min(IOS_RUNGS.length - 1, next));
  if (reading) next = Math.max(next, IOS_RUNGS.indexOf("regular"));
  return IOS_RUNGS[next];
}

/**
 * `material` at `intensity` (0..1): blur, fill opacity and the iOS backdrop name move with it;
 * acrylic follows its own curve, glass-class materials carry the CSS highlight. No material
 * turns into another: clear glass stays clear.
 */
function materialAt(material: Material, intensity: number, reading: boolean): Material {
  const curve = material.glass === undefined ? ACRYLIC_CURVE : GLASS_CURVE;
  const opacity = {
    light: alphaAt(material.opacity.light, intensity, curve),
    dark: alphaAt(material.opacity.dark, intensity, curve),
  };
  return {
    ...material,
    blur: round(material.blur * blurScale(curve, intensity)),
    opacity,
    ios: iosAt(material.ios, intensity, reading),
    intensity,
  };
}

/**
 * The material `name` for `theme`: the entry in the table plus that theme's override, drawn at
 * the final `intensity`. Reading layers keep at least iOS `regular`.
 */
export function materialOf(
  theme: Pick<AppTheme, "spec">,
  name: string,
  intensity: number = DEFAULT_MATERIAL_INTENSITY,
  options: { readonly reading?: boolean } = {},
): Material {
  if (!hasMaterial(name)) throw new Error(`unknown material "${name}"`);
  const base: Material = {
    ...materials[name],
    name,
    intensity: DEFAULT_MATERIAL_INTENSITY,
  };
  const override = (theme.spec.materials as Record<string, MaterialOverride> | undefined)?.[name];
  const resolved = override === undefined ? base : mergeMaterial(base, override);
  return materialAt(resolved, intensity, options.reading ?? false);
}

/** The effective CSS fill opacity of a material: reading layers and Linux raise it to their floor. */
export function effectiveMaterialOpacity(
  material: Pick<Material, "opacity">,
  mode: Mode,
  options: { readonly reading?: boolean; readonly linux?: boolean } = {},
): number {
  let opacity = material.opacity[mode];
  if (options.reading) opacity = Math.max(opacity, MATERIAL_READ_FLOOR[mode]);
  if (options.linux) opacity = Math.max(opacity, MATERIAL_LINUX_FLOOR[mode]);
  return opacity;
}
