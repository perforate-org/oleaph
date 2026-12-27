/**
 * Palette tokens, tints, tone colors, the chart ramp and `ColorExpr` resolution.
 */
import type { Tokens } from "nsh";
import { token } from "nsh";

import { replaceRelativeColors } from "../relative-color";
import type { ColorExpr, Mode, ModeOrFlat, ToneColorKey } from "../spec";
import { activeSpec, cache, isDark, readMode } from "./state";

/** Reactive token proxy object backed by NSH `token()`. */
function tokenGetters<K extends string>(
  names: Record<K, keyof Tokens>,
  fallbacks: Partial<Record<K, K>> = {},
): Record<K, string> {
  const out = {} as Record<K, string>;
  for (const key of Object.keys(names) as K[]) {
    Object.defineProperty(out, key, {
      enumerable: true,
      get: () => {
        const value = readToken(names[key]);
        const fallback = fallbacks[key];
        return value === undefined && fallback !== undefined ? out[fallback] : (value as string);
      },
    });
  }
  return out;
}

export interface Palette {
  background: string;
  card: string;
  cardForeground: string;
  popover: string;
  popoverForeground: string;
  muted: string;
  foreground: string;
  mutedForeground: string;
  primary: string;
  primaryForeground: string;
  primaryInk: string;
  primaryLine: string;
  secondary: string;
  secondaryForeground: string;
  accent: string;
  accentForeground: string;
  border: string;
  line: string;
  input: string;
  ring: string;
  info: string;
  success: string;
  warning: string;
  destructive: string;
  scrim: string;
}

/** Palette role. NSH's default `Tokens` omits several of these until a `theme.json` adds them. */
type ColorRole = keyof Palette;

/**
 * Palette role → token name. The cast keeps `nsh check` clean in an app that has no `theme.json`
 * and only switches themes with `selectTheme`.
 */
const COLOR_TOKENS = {
  background: "background",
  card: "card",
  cardForeground: "card-foreground",
  popover: "popover",
  popoverForeground: "popover-foreground",
  muted: "muted",
  foreground: "foreground",
  mutedForeground: "muted-foreground",
  primary: "primary",
  primaryForeground: "primary-foreground",
  primaryInk: "primary-ink",
  primaryLine: "primary-line",
  secondary: "secondary",
  secondaryForeground: "secondary-foreground",
  accent: "accent",
  accentForeground: "accent-foreground",
  border: "border",
  line: "line",
  input: "input",
  ring: "ring",
  info: "info",
  success: "success",
  warning: "warning",
  destructive: "destructive",
  scrim: "scrim",
} as unknown as Record<ColorRole, keyof Tokens>;

/**
 * The ink a paired fill takes where the app's `theme.json` predates these keys: the ink those faces
 * wore then (the theme's own text on its ground).
 */
const INK_FALLBACKS: Partial<Record<ColorRole, ColorRole>> = {
  primaryInk: "primary",
  primaryLine: "primaryInk",
  cardForeground: "foreground",
  popoverForeground: "foreground",
  secondaryForeground: "foreground",
  accentForeground: "foreground",
};

/** Palette colors read reactively from active `theme.json` tokens. */
export const colors: Palette = tokenGetters(COLOR_TOKENS, INK_FALLBACKS);

/**
 * Read one token by name, once per theme. Same reason as `COLOR_TOKENS`: a consumer without
 * `theme.json` does not list `radius-*` or `font-*` on `Tokens`.
 */
export function readToken(name: string): unknown {
  const m = cache();
  if (!m.tokens.has(name)) m.tokens.set(name, token(name as keyof Tokens));
  return m.tokens.get(name);
}

/**
 * Read a numeric token (`theme.json` px or unitless ms), falling back to the active
 * `ThemeSpec` when the token is missing or not a finite number. The fallback is the contract,
 * not a legacy layer: an app may have no `theme.json`, or one that only carries some keys.
 */
export function readNumberToken(name: string, fallback: number): number {
  const value = readToken(name);
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

/** Mix `color` with transparency (`0`–`1`) using CSS `color-mix`. */
export function alpha(color: string, a: number): string {
  return `color-mix(in srgb, ${color} ${Math.min(Math.max(a, 0), 1) * 100}%, transparent)`;
}

const relativeAlpha = /oklch\(from \{([a-z0-9-]+)\} l c h \/ ([\d.]+)\)/g;

export function resolveTokenAliases(value: string): string {
  const m = cache();
  const cached = m.aliases.get(value);
  if (cached !== undefined) return cached;
  const out = aliases(value);
  m.aliases.set(value, out);
  return out;
}

const UNRESOLVED_OPEN = "\uE000";
const UNRESOLVED_CLOSE = "\uE001";

function aliases(value: string): string {
  const kept: string[] = [];
  const keep = (expression: string) => {
    kept.push(expression);
    return `${UNRESOLVED_OPEN}${kept.length - 1}${UNRESOLVED_CLOSE}`;
  };
  // Old alpha form keeps its `color-mix()` output; the general relative form resolves to oklch().
  const oldAlpha = (whole: string, name: string, a: string) => {
    const c = readToken(name);
    return typeof c === "string" ? alpha(c, Number(a)) : whole;
  };
  const oldResolved = value.replace(relativeAlpha, oldAlpha);
  const replaced = replaceRelativeColors(
    oldResolved,
    (name) => {
      const c = readToken(name);
      return typeof c === "string" ? c : undefined;
    },
    keep,
  );
  const resolved = replaced
    .replaceAll(/var\(--([a-z0-9-]+)\)/g, (whole, name: string) => {
      const c = readToken(name);
      return typeof c === "string" ? c : whole;
    })
    .replaceAll(/\{([a-z0-9-]+)\}/g, (whole, name: string) => {
      const c = readToken(name);
      return typeof c === "string" ? c : whole;
    });
  return resolved.replaceAll(
    new RegExp(`${UNRESOLVED_OPEN}(\\d+)${UNRESOLVED_CLOSE}`, "g"),
    (_, i: string) => kept[Number(i)]!,
  );
}

function resolveTintValue(role: "primary" | ToneColorKey, customAlpha?: number): string {
  const m = cache();
  const key = `${role}:${customAlpha ?? ""}`;
  const cached = m.tints.get(key);
  if (cached !== undefined) return cached;
  const out = resolveTintValue0(role, customAlpha);
  m.tints.set(key, out);
  return out;
}

function resolveTintValue0(role: "primary" | ToneColorKey, customAlpha?: number): string {
  const spec = activeSpec();
  const mode: Mode = isDark() ? "dark" : "light";
  if (customAlpha === undefined) {
    const custom = spec.tokens.tints?.[mode]?.[role];
    if (custom) return resolveTokenAliases(custom);
  }
  const base = colors[role];
  return alpha(base, customAlpha ?? spec.tokens.tintAlpha[mode]);
}

/** Reactive translucent tints (`tints.primary`, `tints.info`, `tints.success`, `tints.warning`, `tints.destructive`). */
export const tints: Record<"primary" | ToneColorKey, string> = {
  get primary() {
    return resolveTintValue("primary");
  },
  get info() {
    return resolveTintValue("info");
  },
  get success() {
    return resolveTintValue("success");
  },
  get warning() {
    return resolveTintValue("warning");
  },
  get destructive() {
    return resolveTintValue("destructive");
  },
};

/** Every tone: `neutral`, the theme's `primary`, or one of the status inks. */
export type Tone = "neutral" | "primary" | ToneColorKey;

/** The ink each paired fill takes: a fill the theme names an ink for, and that ink. */
const PAIRED_INK = {
  primary: "primaryForeground",
  secondary: "secondaryForeground",
  accent: "accentForeground",
} as const satisfies Record<"primary" | "secondary" | "accent", ColorRole>;

/**
 * The ink that pairs with a fill the theme names one for (`primary`, `secondary`, `accent`), and `undefined`
 * for any other fill: a tint or a wash of another colour, whose content keeps the ink it has.
 * `fill` is the colour the view is painted in, resolved or a token (the two name the same fill
 * where a theme aliases one to the other, as every theme aliases `muted` to `secondary`).
 */
export function pairedInk(
  fill: string | null | undefined,
  role: "primary" | "secondary" | "accent",
): string | undefined {
  if (fill === null || fill === undefined) return undefined;
  if (resolveColor(fill) !== resolveColor(colors[role])) return undefined;
  return colors[PAIRED_INK[role]];
}

/** Semantic text/border color for a UI tone. */
export const toneColor = (tone: Tone): string =>
  tone === "neutral"
    ? colors.mutedForeground
    : tone === "primary"
      ? colors.primaryInk
      : colors[tone];

/**
 * Subtle background tint for a UI tone: the tone's color as a low wash, so it reads on any surface
 * it lands on (a card, a well, a muted block). `neutral` washes its `toneColor`, `muted-foreground`.
 */
export const toneTint = (tone: Tone): string =>
  tone === "neutral"
    ? alpha(colors.mutedForeground, activeSpec().tokens.tintAlpha[isDark() ? "dark" : "light"])
    : tints[tone];

/** Token name → palette role, so a named colour falls back the way `colors` does. */
const ROLE_OF_TOKEN = new Map<string, ColorRole>(
  (Object.keys(COLOR_TOKENS) as ColorRole[]).map((role) => [COLOR_TOKENS[role], role]),
);

/** A colour a spec names: a palette role's value, else a literal or an alias resolved. */
function namedColor(name: string): string {
  const role = ROLE_OF_TOKEN.get(name);
  return role === undefined ? resolveTokenAliases(name) : colors[role];
}

/** Resolve any `ColorExpr` (or mode-wrapped color) to a CSS color string, or `null` for `"none"`. */
export function resolveColor(
  expr: ModeOrFlat<ColorExpr | "none" | null> | undefined,
): string | null {
  if (expr === undefined || expr === null) return null;
  const m = cache();
  const key = colorKey(expr);
  if (m.colors.has(key)) return m.colors.get(key)!;
  const out = resolveColor0(expr);
  m.colors.set(key, out);
  return out;
}

/** Structural memo key for a color expression; the active mode is part of the epoch. */
function colorKey(expr: ModeOrFlat<ColorExpr | "none" | null>): string {
  if (expr === null) return "null";
  if (typeof expr === "string") return `s:${expr}`;
  if ("light" in expr && "dark" in expr) return `m:${colorKey(expr.light)}|${colorKey(expr.dark)}`;
  if ("tint" in expr) return `t:${expr.tint}:${expr.alpha ?? ""}`;
  return `c:${expr.color}:${expr.alpha ?? ""}`;
}

function resolveColor0(expr: ModeOrFlat<ColorExpr | "none" | null> | undefined): string | null {
  if (expr === undefined || expr === null) return null;
  const unwrapped = readMode(expr);
  if (unwrapped === null || unwrapped === "none") return null;
  if (typeof unwrapped === "string") {
    return namedColor(unwrapped);
  }
  if ("tint" in unwrapped) {
    return resolveTintValue(unwrapped.tint, unwrapped.alpha);
  }
  if ("color" in unwrapped) {
    const base = namedColor(unwrapped.color);
    return unwrapped.alpha === undefined ? base : alpha(base, unwrapped.alpha);
  }
  return null;
}

/** Reactive 5-series chart colors: the theme's own, else `primary`, then the four status inks. */
function chartAt(index: 0 | 1 | 2 | 3 | 4): string {
  const m = cache();
  const cached = m.charts.get(index);
  if (cached !== undefined) return cached;
  const value = chartAt0(index);
  m.charts.set(index, value);
  return value;
}

function chartAt0(index: 0 | 1 | 2 | 3 | 4): string {
  const own = readToken(`chart-${index + 1}`);
  if (typeof own === "string") return own;
  return [colors.primary, colors.info, colors.success, colors.warning, colors.destructive][index]!;
}

export const chart = {
  get chart1() {
    return chartAt(0);
  },
  get chart2() {
    return chartAt(1);
  },
  get chart3() {
    return chartAt(2);
  },
  get chart4() {
    return chartAt(3);
  },
  get chart5() {
    return chartAt(4);
  },
};

/**
 * The colors of an identity (a person, a tag, a channel) named by `key`: a ground, an edge and an
 * ink in one of twelve OkLCH hues the key hashes to. Every hue has one lightness and chroma, so
 * every identity has one visual weight and its ink holds WCAG AA on its ground in light and dark.
 * The hue belongs to the key, not to the theme, and the lightness follows the appearance.
 */
export function identityColor(key: string): {
  background: string;
  foreground: string;
  border: string;
} {
  const h = identityHue(key);
  return isDark()
    ? {
        background: oklchHex(0.3, 0.05, h),
        foreground: oklchHex(0.82, 0.11, h),
        border: oklchHex(0.36, 0.06, h),
      }
    : {
        background: oklchHex(0.97, 0.032, h),
        foreground: oklchHex(0.5, 0.145, h),
        border: oklchHex(0.89, 0.05, h),
      };
}

/** The hues an identity can take: twelve, evenly spaced. */
const IDENTITY_HUES = 12;

/** FNV-1a of `text`: a stable hash, so a key keeps its hue. */
function fnv1a(text: string): number {
  let h = 2166136261;
  for (const c of text) {
    h ^= c.codePointAt(0) ?? 0;
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

/** The hue of `key` on the ring, in degrees. */
function identityHue(key: string): number {
  return (fnv1a(key) % IDENTITY_HUES) * (360 / IDENTITY_HUES);
}

/** `#rrggbb` of an OkLCH color (clipped to sRGB), so it fits an arbitrary
 * Tailwind class (`text-[#…]`) as well as a style. */
function oklchHex(l: number, c: number, h: number): string {
  const r = (h * Math.PI) / 180;
  const a = c * Math.cos(r);
  const b = c * Math.sin(r);
  const l3 = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m3 = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s3 = (l - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const channel = (x: number) => {
    const v = Math.min(1, Math.max(0, x));
    const encoded = v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055;
    return Math.round(encoded * 255)
      .toString(16)
      .padStart(2, "0");
  };
  return (
    "#" +
    channel(4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3) +
    channel(-1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3) +
    channel(-0.0041960863 * l3 - 0.7034186147 * m3 + 1.707614701 * s3)
  );
}
