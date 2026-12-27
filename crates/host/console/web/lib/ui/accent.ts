/**
 * System accent resolution (`docs/theme.md`): a theme whose `accent` is `"system"` takes its primary
 * colour from the platform's `accentColor()`. An app patch that states its own primary resolves to
 * `"theme"` in `defineTheme`. Pure colour maths lives here so tests can cover every branch without an NSH host.
 */
import {
  contrastRatio,
  luminance,
  oklchColor,
  parseColor,
  readableForeground,
  rgbToOklch,
} from "./relative-color";
import { compileNshTheme, defineTheme, resolvePalette } from "./schema";
import type {
  AccentChoice,
  AccentSource,
  AppTheme,
  CorePalette,
  Mode,
  ThemeSpec,
  TokensSpec,
} from "./spec";

/** Text and accent ink must reach the WCAG AA body-text ratio on every surface. */
const TEXT_CONTRAST = 4.5;

/**
 * A system accent wears the platforms' white label while white reaches this ratio: they write white
 * on their accent buttons (macOS's default blue is about 4:1 against white), whatever label the
 * theme's own primary had (Material's dark one is a deep violet, WinUI's dark one black). Only an
 * accent too light for white (a yellow) takes the label its contrast picks.
 */
const LABEL_CONTRAST = 3;

/** The label the platforms write on their accent. */
const SYSTEM_LABEL = "oklch(1 0 0)";

/** A focus ring must reach the WCAG non-text UI ratio on every surface. */
const RING_CONTRAST = 3;

/**
 * Decide whether to follow the system accent: only when the theme asks for it and the host reports a
 * parsable colour. Returns the colour to use, or
 * `null` for the theme's own primary.
 */
export function chooseSystemAccent(
  accent: AccentSource | undefined,
  systemColor: string | null,
): string | null {
  if (accent !== "system" || typeof systemColor !== "string") return null;
  const value = systemColor.trim();
  if (value.length === 0) return null;
  try {
    parseColor(value);
  } catch {
    return null;
  }
  return value;
}

/** The surfaces an accent ink or focus ring has to read against in one appearance. */
function backgrounds(palette: CorePalette): string[] {
  const values = [
    palette.background,
    palette.card,
    palette.popover,
    palette.muted,
    palette.secondary,
    palette.accent,
  ];
  return values.filter((value) => {
    try {
      parseColor(value);
      return true;
    } catch {
      return false;
    }
  });
}

function meets(color: string, surfaces: readonly string[], minimum: number): boolean {
  return surfaces.every((surface) => contrastRatio(color, surface) >= minimum);
}

/**
 * The closest same-hue colour to `color` that reaches `minimum` against every surface. If `color`
 * already passes it is returned unchanged, so a readable system accent stays exactly the platform
 * colour. Otherwise lightness moves in OKLCH, preserving hue and chroma.
 */
function readableAccent(color: string, surfaces: readonly string[], minimum: number): string {
  if (surfaces.length === 0 || meets(color, surfaces, minimum)) return color;
  const base = rgbToOklch(parseColor(color));
  let closest: { color: string; distance: number } | null = null;
  const steps = 200;
  for (let i = 0; i <= steps; i += 1) {
    const l = i / steps;
    const candidate = oklchColor(l, base.c, base.h);
    if (!meets(candidate, surfaces, minimum)) continue;
    const distance = Math.abs(l - base.l);
    if (closest === null || distance < closest.distance - 1e-9) {
      closest = { color: candidate, distance };
    }
  }
  if (closest !== null) return closest.color;
  const surfaceLuminance =
    surfaces.reduce((sum, surface) => sum + luminance(surface), 0) / surfaces.length;
  return surfaceLuminance >= 0.5 ? oklchColor(0, base.c, base.h) : oklchColor(1, base.c, base.h);
}

/** Whether a custom tint already follows `primary` through a relative or CSS variable reference. */
function followsPrimary(tint: string | undefined): boolean {
  return tint !== undefined && (tint.includes("{primary}") || tint.includes("var(--primary)"));
}

function accentPalette(palette: CorePalette, chosen: string): CorePalette {
  // The palette's relative neutrals follow `primary`, so set it before resolving them and the
  // surfaces the accent ink is measured against.
  const resolved = resolvePalette({ ...palette, primary: chosen });
  const surfaces = backgrounds(resolved);
  const ink = readableAccent(chosen, surfaces, TEXT_CONTRAST);
  const ring = readableAccent(chosen, surfaces, RING_CONTRAST);
  return {
    ...resolved,
    primary: chosen,
    "primary-foreground":
      contrastRatio(SYSTEM_LABEL, chosen) >= LABEL_CONTRAST
        ? SYSTEM_LABEL
        : readableForeground(chosen),
    "primary-ink": ink,
    ring,
  };
}

function accentTints(tokens: TokensSpec, chosen: string): TokensSpec["tints"] {
  const original = tokens.tints;
  const out: Partial<Record<Mode, Partial<Record<"primary", string>>>> = {};
  for (const mode of ["light", "dark"] as const) {
    const tint = original?.[mode]?.primary;
    if (followsPrimary(tint)) continue;
    const alpha = tokens.tintAlpha[mode];
    out[mode] = { primary: `color-mix(in srgb, ${chosen} ${alpha * 100}%, transparent)` };
  }
  if (out.light === undefined && out.dark === undefined) return original;
  return {
    ...original,
    ...out,
  };
}

/** A resolved spec whose primary comes from `chosen`, with every primary-derived token following it. */
function applySystemAccent(spec: ThemeSpec, chosen: string): ThemeSpec {
  const tokens: TokensSpec = {
    ...spec.tokens,
    light: accentPalette(spec.tokens.light, chosen),
    dark: accentPalette(spec.tokens.dark, chosen),
    tints: accentTints(spec.tokens, chosen),
  };
  return { ...spec, tokens };
}

interface Effective {
  readonly system: string;
  readonly theme: AppTheme;
}

const effectiveThemes = new WeakMap<AppTheme, Effective>();

/**
 * Resolve a theme against the host's current system accent. Returns `theme` unchanged when it does
 * not follow the system; otherwise a cached effective theme
 * with recompiled `theme.json` tokens.
 */
export function withSystemAccent(theme: AppTheme, systemColor: string | null): AppTheme {
  const chosen = chooseSystemAccent(theme.spec.accent, systemColor);
  if (chosen === null) return theme;
  const cached = effectiveThemes.get(theme);
  if (cached?.system === chosen) return cached.theme;
  const spec = applySystemAccent(theme.spec, chosen);
  const effective: AppTheme = {
    id: theme.id,
    label: theme.label,
    theme: compileNshTheme(spec),
    spec,
  };
  effectiveThemes.set(theme, { system: chosen, theme: effective });
  return effective;
}

const chosenThemes = new WeakMap<AppTheme, Map<AccentChoice, AppTheme>>();

/**
 * `theme` with its primary taken from `accent`: its own palette, the platform's accent, or a colour.
 * A colour goes through the system accent's derivation (label, readable ink, ring, tint) and then
 * stands as the theme's own primary, so the platform's accent does not replace it; one that does not
 * parse leaves the theme's own. Made once per theme and accent, and `theme` itself when it already
 * takes its primary from there.
 */
export function withAccent(theme: AppTheme, accent: AccentChoice): AppTheme {
  if ((theme.spec.accent ?? "theme") === accent) return theme;
  const made = chosenThemes.get(theme) ?? new Map<AccentChoice, AppTheme>();
  chosenThemes.set(theme, made);
  const cached = made.get(accent);
  if (cached) return cached;
  const from = (base: AppTheme, source: AccentSource) =>
    defineTheme({ id: theme.id, label: theme.label, extends: base.spec, accent: source });
  const chosen =
    accent === "theme" || accent === "system"
      ? from(theme, accent)
      : from(withSystemAccent(from(theme, "system"), accent), "theme");
  made.set(accent, chosen);
  return chosen;
}
