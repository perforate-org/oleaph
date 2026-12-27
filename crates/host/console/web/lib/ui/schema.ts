/**
 * Builds a theme from its spec (spec.ts): defineTheme merges a sparse patch onto the theme it
 * extends, validates the result and compiles theme.json. An L1 paradigm and seeds are expanded
 * into the spec's fields here and are not stored on it.
 */
import { hasMaterial, type MaterialName, type MaterialOverride, mergeMaterial } from "./materials";
import { mergeSpec } from "./merge-spec";
import { expandParadigm, type ParadigmPatch } from "./paradigm";
import {
  contrastRatio,
  evaluateRelativeOklch,
  parseOklchValue,
  parseRelativeOklch,
} from "./relative-color";
import { applySeeds } from "./seeds";
import type {
  AppTheme,
  ChartColorKey,
  CoreColorKey,
  CorePalette,
  DeepPartial,
  EasingName,
  NshThemeFile,
  PairedForegroundKey,
  SurfaceRole,
  ThemePatch,
  ThemeSpec,
  Tiered,
  TokensSpec,
  TypeRole,
} from "./spec";

const CORE_KEYS: readonly CoreColorKey[] = [
  "background",
  "card",
  "popover",
  "muted",
  "foreground",
  "muted-foreground",
  "primary",
  "primary-foreground",
  "primary-ink",
  "secondary",
  "accent",
  "border",
  "line",
  "input",
  "ring",
  "info",
  "success",
  "warning",
  "destructive",
];

const PAIRED_FOREGROUNDS: readonly PairedForegroundKey[] = [
  "card-foreground",
  "popover-foreground",
  "secondary-foreground",
  "accent-foreground",
];

const CHART_KEYS: readonly ChartColorKey[] = [
  "chart-1",
  "chart-2",
  "chart-3",
  "chart-4",
  "chart-5",
];

/** The default chart ramp: `primary` leads, then the four status inks. */
const CHART_RAMP: readonly CoreColorKey[] = [
  "primary",
  "info",
  "success",
  "warning",
  "destructive",
];

/** Whether a palette entry is written as a relative colour (or tries to reference a token). */
function isRelativePaletteValue(value: string): boolean {
  return /^oklch\(\s*from\b/i.test(value.trim()) || value.includes("{");
}

/**
 * A palette may derive entries from its own `primary` with `oklch(from {primary} <L> <C> <H>)`.
 * `primary` itself is the one seed and stays plain: no chains, cycles or other token references.
 */
function validatePalette(palette: CorePalette, where: string): void {
  const primary = palette.primary;
  if (isRelativePaletteValue(primary)) {
    throw new Error(`${where}: palette.primary must be a plain colour, not a relative colour`);
  }
  let usesRelative = false;
  for (const [key, value] of Object.entries(palette) as [keyof CorePalette, string | undefined][]) {
    if (key === "primary" || typeof value !== "string" || !isRelativePaletteValue(value)) continue;
    usesRelative = true;
    const parsed = parseRelativeOklch(value);
    if (!parsed) {
      throw new Error(
        `${where}: palette.${key} is not a valid relative colour; expected oklch(from {primary} <L> <C> <H>)`,
      );
    }
    if (parsed.token !== "primary") {
      throw new Error(
        `${where}: palette.${key} references {${parsed.token}}; a palette entry may only reference {primary}`,
      );
    }
  }
  if (usesRelative && parseOklchValue(primary) === undefined) {
    throw new Error(
      `${where}: palette.primary "${primary}" must be a parseable colour to resolve relative entries`,
    );
  }
}

/**
 * Resolve a palette's relative entries against its own `primary`. Palette sources keep their
 * expressions so a changed `primary` (system accent or patch) re-tints them without extra code;
 * every consumer that reads palette colours resolves them through here.
 */
export function resolvePalette(palette: CorePalette): CorePalette {
  validatePalette(palette, "palette");
  const base = parseOklchValue(palette.primary);
  let out: Record<string, string | undefined> | undefined;
  for (const [key, value] of Object.entries(palette) as [keyof CorePalette, string | undefined][]) {
    if (typeof value !== "string" || !isRelativePaletteValue(value)) continue;
    const parsed = parseRelativeOklch(value);
    if (!parsed || !base) continue;
    out ??= { ...palette };
    out[key] = evaluateRelativeOklch(parsed, base);
  }
  return (out ?? palette) as CorePalette;
}

/** A line or a mark must reach the WCAG non-text ratio on the surfaces it is drawn on. */
const LINE_CONTRAST = 3;

/**
 * The accent for lines and marks: the theme's own `primary` where it reads on the page, a card and a
 * popover, else the deeper `primary-ink` (a lime on white). A colour that cannot be measured takes
 * the ink; a palette with no ink of its own has only `primary`.
 */
function accentLine(palette: CorePalette): string {
  const { primary, background, card, popover } = palette;
  if (palette["primary-ink"] === undefined) return "var(--primary)";
  try {
    return [background, card, popover].every(
      (surface) => contrastRatio(primary, surface) >= LINE_CONTRAST,
    )
      ? "var(--primary)"
      : "var(--primary-ink)";
  } catch {
    return "var(--primary-ink)";
  }
}

function compilePalette(palette: CorePalette): Record<string, string> {
  const resolved = resolvePalette(palette);
  const out: Record<string, string> = {};
  for (const key of CORE_KEYS) {
    if (key === "primary-ink") continue;
    out[key] = resolved[key];
  }
  out["primary-ink"] = resolved["primary-ink"] ?? "var(--primary)";
  out["primary-line"] = accentLine(resolved);
  for (const key of PAIRED_FOREGROUNDS) {
    out[key] = resolved[key] ?? "var(--foreground)";
  }
  CHART_KEYS.forEach((key, index) => {
    out[key] = resolved[key] ?? `var(--${CHART_RAMP[index]})`;
  });
  return out;
}

/** Compile a `ThemeSpec`'s `tokens` into the NSH `theme.json` structure. */
export function compileNshTheme(spec: ThemeSpec): NshThemeFile {
  const { font, radius, fixed, light, dark } = spec.tokens;
  const themeVars: Record<string, string> = {
    "font-sans": font?.sans ?? "system-ui",
    "font-mono": font?.mono ?? "monospace",
    radius: `${radius.control}px`,
    "radius-md": `${radius.control}px`,
    "radius-lg": `${radius.container}px`,
    "radius-xl": `${radius.modal}px`,
    scrim: fixed.scrim,
  };

  const px = (value: number) => `${value}px`;
  const tieredPx = (name: string, pointer: number, touch: number) => {
    themeVars[name] = px(pointer);
    themeVars[`${name}-touch`] = px(touch);
  };
  const { height, icon, density, control, item, hit, stroke, typography } = spec.metrics;

  for (const step of ["sm", "md", "lg"] as const) {
    tieredPx(`height-${step}`, height.pointer[step], height.touch[step]);
    tieredPx(`icon-${step}`, icon.pointer[step], icon.touch[step]);
  }
  for (const part of ["pad", "gap"] as const) {
    tieredPx(`density-${part}`, density.pointer[part], density.touch[part]);
  }
  for (const part of ["padding", "gap"] as const) {
    tieredPx(`control-${part}`, control.pointer[part], control.touch[part]);
  }
  for (const part of ["inset", "pad", "bleed"] as const) {
    tieredPx(`item-${part}`, item.pointer[part], item.touch[part]);
  }
  tieredPx("hit", hit.pointer, hit.touch);

  for (const role of Object.keys(SHARED_TYPE_SCALE) as TypeRole[]) {
    const scale = SHARED_TYPE_SCALE[role];
    themeVars[`text-${role}`] = px(scale.fontSize.pointer);
    themeVars[`text-${role}--line-height`] = px(scale.lineHeight.pointer);
    themeVars[`text-${role}-touch`] = px(scale.fontSize.touch);
    themeVars[`text-${role}-touch--line-height`] = px(scale.lineHeight.touch);
    themeVars[`text-${role}--font-weight`] = String(typography[role].fontWeight);
    themeVars[`text-${role}--letter-spacing`] = px(typography[role].letterSpacing);
  }

  themeVars["stroke-hairline"] = px(stroke.hairline);
  themeVars["stroke-control"] = px(stroke.control);
  themeVars["focus-width"] = px(spec.feedback.focus.width);
  themeVars["focus-offset"] = px(spec.feedback.focus.offset);
  for (const role of ["instant", "fast", "base", "slow", "slower"] as const) {
    themeVars[`duration-${role}`] = String(spec.motion[role].duration);
  }

  return {
    name: spec.label,
    cssVars: {
      theme: themeVars,
      light: compilePalette(light),
      dark: compilePalette(dark),
    },
  };
}

export const SHARED_TYPE_SCALE: Record<
  TypeRole,
  { readonly fontSize: Tiered<number>; readonly lineHeight: Tiered<number> }
> = {
  micro: { fontSize: { pointer: 10, touch: 10.5 }, lineHeight: { pointer: 14, touch: 14 } },
  caption: { fontSize: { pointer: 11, touch: 12 }, lineHeight: { pointer: 16, touch: 16 } },
  detail: { fontSize: { pointer: 12, touch: 13 }, lineHeight: { pointer: 16, touch: 20 } },
  body: { fontSize: { pointer: 13, touch: 15 }, lineHeight: { pointer: 20, touch: 20 } },
  label: { fontSize: { pointer: 14, touch: 15 }, lineHeight: { pointer: 20, touch: 20 } },
  title: { fontSize: { pointer: 16, touch: 16 }, lineHeight: { pointer: 24, touch: 24 } },
  headline: { fontSize: { pointer: 20, touch: 22 }, lineHeight: { pointer: 28, touch: 28 } },
  display: { fontSize: { pointer: 26, touch: 28 }, lineHeight: { pointer: 32, touch: 36 } },
};

export const EASING_BEZIERS: Record<EasingName, readonly [number, number, number, number]> = {
  linear: [0, 0, 1, 1],
  "out-cubic": [0.333333, 1, 0.666667, 1],
  "in-cubic": [0.333333, 0, 0.666667, 0],
  "in-out-cubic": [0.65, 0, 0.35, 1],
  standard: [0.2, 0, 0, 1],
  "soft-settle": [0.22, 1, 0.36, 1],
  "emphasized-decelerate": [0.05, 0.7, 0.1, 1],
  "emphasized-accelerate": [0.3, 0, 0.8, 0.15],
  decelerate: [0, 0, 0, 1],
  accelerate: [1, 0, 1, 1],
  "point-to-point": [0.55, 0.55, 0, 1],
};

/** Merge a paradigm's sparse L2 fields onto a base spec. Identity and `meta` stay put. */
function withParadigm(base: ThemeSpec, patch: ParadigmPatch): ThemeSpec {
  return {
    ...base,
    tokens: mergeTokens(base.tokens, patch.tokens),
    metrics: mergeSpec(base.metrics, patch.metrics),
    elevation: mergeSpec(base.elevation, patch.elevation),
    surfaces: mergeSpec(base.surfaces, patch.surfaces),
    feedback: mergeSpec(base.feedback, patch.feedback),
    motion: mergeSpec(base.motion, patch.motion),
    controls: mergeSpec(base.controls, patch.controls),
  };
}

/**
 * Merge a sparse token patch onto its parent. For each appearance whose palette the patch states
 * (`light` or `dark`), inherited derived foregrounds the patch does not declare are cleared so
 * they fall back to the new palette; the other appearance is untouched. `tints` are not inherited
 * when a palette is stated, because they are computed for it and have to be stated with it; a
 * patch that states no palette keeps the parent's `tints`.
 */
function mergeTokens(base: TokensSpec, patch: ThemePatch["tokens"]): TokensSpec {
  const merged = mergeSpec(base, patch);
  if (!patch?.light && !patch?.dark) return merged;
  const clearUndeclaredInk = (
    basePalette: CorePalette,
    patchPalette?: DeepPartial<CorePalette>,
  ) => {
    if (!patchPalette) return basePalette;
    const out: Record<string, unknown> = { ...basePalette };
    for (const key of ["primary-ink", ...PAIRED_FOREGROUNDS] as const) {
      if (patchPalette[key] === undefined) delete out[key];
    }
    return out as unknown as CorePalette;
  };
  return {
    ...merged,
    light: clearUndeclaredInk(merged.light, patch.light),
    dark: clearUndeclaredInk(merged.dark, patch.dark),
    tints: patch.tints,
  };
}

/** The fields a theme may override on a material (`MaterialOverride`). */
const MATERIAL_OVERRIDE_FIELDS = new Set(["blur", "saturate", "opacity"]);

/** The surface roles that may carry a material and an intensity. */
const MATERIAL_ROLES: ReadonlySet<string> = new Set(["chrome", "overlay", "modal", "hint", "dock"]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isUnit(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= 1;
}

/** A spec names only materials the table defines, and overrides only their known fields. */
function validateMaterialReferences(spec: ThemeSpec): void {
  for (const [name, override] of Object.entries(spec.materials ?? {})) {
    if (!hasMaterial(name)) {
      throw new Error(`theme(${spec.id}): unknown material "${name}"`);
    }
    for (const key of Object.keys(override)) {
      if (!MATERIAL_OVERRIDE_FIELDS.has(key)) {
        throw new Error(`theme(${spec.id}): material "${name}" has unknown field "${key}"`);
      }
    }
    if (
      override.blur !== undefined &&
      !(typeof override.blur === "number" && Number.isFinite(override.blur) && override.blur > 0)
    ) {
      throw new Error(`theme(${spec.id}): material "${name}" blur must be a positive number`);
    }
    if (
      override.saturate !== undefined &&
      !(
        typeof override.saturate === "number" &&
        Number.isFinite(override.saturate) &&
        override.saturate >= 0
      )
    ) {
      throw new Error(
        `theme(${spec.id}): material "${name}" saturate must be a non-negative number`,
      );
    }
    if (override.opacity !== undefined) {
      const opacity = override.opacity;
      if (
        !isRecord(opacity) ||
        !isUnit(opacity.light) ||
        !isUnit(opacity.dark) ||
        Object.keys(opacity).some((key) => key !== "light" && key !== "dark")
      ) {
        throw new Error(
          `theme(${spec.id}): material "${name}" opacity needs light and dark between 0 and 1`,
        );
      }
    }
  }
  for (const role of Object.keys(spec.surfaces) as SurfaceRole[]) {
    const surface = spec.surfaces[role] as unknown as Record<string, unknown>;
    const layers: readonly [string, Record<string, unknown>][] = [
      ["", surface],
      ...(["light", "dark"] as const).flatMap((mode) => {
        const layer = surface[mode];
        return isRecord(layer) ? [[`.${mode}`, layer] as [string, Record<string, unknown>]] : [];
      }),
    ];
    for (const [suffix, layer] of layers) {
      const material = layer.material;
      if (
        material !== undefined &&
        material !== null &&
        (typeof material !== "string" || !hasMaterial(material))
      ) {
        throw new Error(
          `theme(${spec.id}): surface "${role}"${suffix} uses unknown material ${JSON.stringify(material)}`,
        );
      }
      if (material !== undefined && material !== null && !MATERIAL_ROLES.has(role)) {
        throw new Error(
          `theme(${spec.id}): surfaces.${role}${suffix}.material is only allowed on chrome, overlay, modal, hint and dock`,
        );
      }
      const intensity = layer.intensity;
      if (intensity === undefined) continue;
      if (!MATERIAL_ROLES.has(role)) {
        throw new Error(
          `theme(${spec.id}): surfaces.${role}${suffix}.intensity is only allowed on chrome, overlay, modal, hint and dock`,
        );
      }
      if (!isUnit(intensity)) {
        throw new Error(
          `theme(${spec.id}): surfaces.${role}${suffix}.intensity must be between 0 and 1`,
        );
      }
    }
  }
}

/** Merge theme material overrides: each material's fields merge through `mergeMaterial`. */
function mergeMaterialOverrides(
  base: Partial<Record<MaterialName, MaterialOverride>>,
  patch: Partial<Record<MaterialName, MaterialOverride>> | undefined,
): Partial<Record<MaterialName, MaterialOverride>> {
  const out: Record<string, MaterialOverride> = { ...base };
  for (const [name, override] of Object.entries(patch ?? {})) {
    const previous = out[name];
    out[name] = previous === undefined ? override : mergeMaterial(previous, override);
  }
  return out as Partial<Record<MaterialName, MaterialOverride>>;
}

/** Source patch of each theme built with `extends`, for tooling (`themePatch`). */
const patches = new WeakMap<AppTheme, ThemePatch>();

/**
 * Create a complete `ThemeSpec` and runtime `AppTheme` from either a full `ThemeSpec` or a sparse
 * patch extending another theme. For a patch the merge order is the extended theme, then
 * `expandParadigm` when `paradigm` is set, then the `seeds` derivation, then the patch's own L2
 * fields. Omitting both keeps the previous merge.
 */
export function defineTheme(input: ThemeSpec | ThemePatch): AppTheme {
  let spec: ThemeSpec;
  if ("extends" in input) {
    const base = patchBase(input);
    const materials = mergeMaterialOverrides(base.materials ?? {}, input.materials);
    const window = mergeSpec(base.window, input.window);
    spec = {
      id: input.id,
      label: input.label,
      // An app that states its own primary has chosen its colour: it stops following the system
      // accent unless it asks for it again.
      accent:
        input.accent ??
        (input.tokens?.light?.primary !== undefined || input.tokens?.dark?.primary !== undefined
          ? "theme"
          : base.accent),
      tokens: mergeTokens(base.tokens, input.tokens),
      metrics: mergeSpec(base.metrics, input.metrics),
      elevation: mergeSpec(base.elevation, input.elevation),
      surfaces: mergeSpec(base.surfaces, input.surfaces),
      feedback: mergeSpec(base.feedback, input.feedback),
      motion: mergeSpec(base.motion, input.motion),
      controls: mergeSpec(base.controls, input.controls),
      ...(window !== undefined ? { window } : {}),
      ...(Object.keys(materials).length > 0 ? { materials } : {}),
      meta: input.meta,
    };
  } else {
    spec = input;
  }
  validateMaterialReferences(spec);
  validatePalette(spec.tokens.light, `theme(${spec.id}): tokens.light`);
  validatePalette(spec.tokens.dark, `theme(${spec.id}): tokens.dark`);
  const theme: AppTheme = {
    id: spec.id,
    label: spec.label,
    theme: compileNshTheme(spec),
    spec,
  };
  if ("extends" in input) patches.set(theme, input);
  return theme;
}

/** The sparse patch a theme was built from, or `undefined` for a full spec (`nsh-gallery`). */
export function themePatch(theme: AppTheme): ThemePatch | undefined {
  return patches.get(theme);
}

/** What a theme's patch overrides: its parent spec after paradigm expansion and seeds. */
export function inheritedSpec(theme: AppTheme): ThemeSpec | undefined {
  const patch = patches.get(theme);
  return patch === undefined ? undefined : patchBase(patch);
}

/** The spec a patch starts from: `extends`, expanded by `paradigm`, then adjusted by `seeds`. */
function patchBase(patch: ThemePatch): ThemeSpec {
  const expanded = patch.paradigm
    ? withParadigm(patch.extends, expandParadigm(patch.paradigm))
    : patch.extends;
  return applySeeds(expanded, patch.seeds);
}
