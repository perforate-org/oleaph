/**
 * Built-in theme-switch shaders and CSS color parsing.
 *
 * Pure TypeScript and shader source: this file does not import `nsh`, so the CLI, Node and Bun
 * tests can read it. NSH supplies `nsh`, `uniforms`, `sample_from` and `sample_to` when it compiles
 * a source. A theme switch is the only GPU path: surfaces draw their fill, edge, sheen, shadow and
 * backdrop blur in CSS.
 */
import type { ThemeSwitchKind } from "./spec";

// The noise a dissolve dissolves through.
const HASH = /* wgsl */ `
fn hash(p: vec2f) -> f32 {
  let q = bitcast<vec2u>(vec2i(floor(p)));
  var h = (q.x * 1597334677u) ^ (q.y * 3812015801u);
  h = h * 1664525u + 1013904223u;
  h = (h ^ (h >> 16u)) * 2246822519u;
  h = h ^ (h >> 13u);
  return f32(h >> 8u) / 16777216.0;
}`;

/**
 * Theme-switch shaders for the kinds that are not a plain fade.
 * Every source defines `fn shade(uv: vec2f) -> vec4f` and reads `nsh.progress`, `sample_from` and `sample_to`.
 */
export const TRANSITION_SHADERS: Record<
  Exclude<ThemeSwitchKind, "none" | "fade">,
  { readonly source: string }
> = {
  dissolve: {
    source: /* wgsl */ `${HASH}
fn shade(uv: vec2f) -> vec4f {
  let n = hash(uv * nsh.size * max(nsh.scale, 1.0));
  let edge = mix(-0.06, 1.06, nsh.progress);
  let t = 1.0 - smoothstep(edge - 0.06, edge + 0.06, n);
  return mix(sample_from(uv), sample_to(uv), t);
}`,
  },
  "radial-wipe": {
    source: /* wgsl */ `
fn shade(uv: vec2f) -> vec4f {
  let aspect = nsh.size.x / max(nsh.size.y, 1.0);
  let p = (uv - vec2f(0.5)) * vec2f(aspect, 1.0);
  let d = length(p);
  let max_d = length(vec2f(aspect * 0.5, 0.5));
  let reach = mix(-0.12, max_d, nsh.progress);
  let t = 1.0 - smoothstep(reach, reach + 0.12, d);
  return mix(sample_from(uv), sample_to(uv), t);
}`,
  },
};

/** A four-component uniform: `vec4f` in WGSL. */
export type Vec4 = readonly [number, number, number, number];

const clamp01 = (n: number): number => Math.min(1, Math.max(0, n));

/** sRGB-encoded component from a linear one. */
const encode = (c: number): number =>
  c <= 0.0031308 ? 12.92 * c : 1.055 * Math.pow(c, 1 / 2.4) - 0.055;

function hslToRgb(h: number, s: number, l: number): [number, number, number] {
  const k = (n: number) => (n + h / 30) % 12;
  const a = s * Math.min(l, 1 - l);
  const f = (n: number) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
  return [f(0), f(8), f(4)];
}

function oklabToRgb(L: number, a: number, b: number): [number, number, number] {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
  const g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
  const bl = -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s;
  return [clamp01(encode(r)), clamp01(encode(g)), clamp01(encode(bl))];
}

/** One channel or alpha token: `50%`, `0.5`, or (for 0–255 channels) `128`. */
function component(token: string, scale: number): number {
  const t = token.trim();
  return t.endsWith("%") ? (Number.parseFloat(t) / 100) * scale : Number.parseFloat(t);
}

/** Split top-level comma-separated arguments inside `color-mix(...)` without splitting nested `rgb(...)` / `oklch(...)`. */
function splitTopLevelCommas(input: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < input.length; i++) {
    const ch = input[i];
    if (ch === "(") depth += 1;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    else if (ch === "," && depth === 0) {
      parts.push(input.slice(start, i).trim());
      start = i + 1;
    }
  }
  parts.push(input.slice(start).trim());
  return parts;
}

function parseColorMixStop(stop: string): { color: string; pct: number | null } {
  const match = /^(.+?)\s+([0-9.]+)%$/.exec(stop.trim());
  if (!match) return { color: stop.trim(), pct: null };
  const pct = Number.parseFloat(match[2]!);
  return Number.isFinite(pct)
    ? { color: match[1]!.trim(), pct }
    : { color: stop.trim(), pct: null };
}

/**
 * Parse a CSS color into straight 0–1 RGBA, in pure TypeScript (no `nsh`, no DOM). Reads `#rgb`,
 * `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`/`rgba()`, `hsl()`/`hsla()`, `oklch()`, `oklab()`,
 * `color-mix()`, and `transparent`, with comma or space syntax. A color that states no alpha takes
 * `fallbackAlpha`; one that cannot be read is black at `fallbackAlpha`.
 */
export function parseCssColorToRgba(css: string, fallbackAlpha = 1): Vec4 {
  const s = css.trim().toLowerCase();
  const black: Vec4 = [0, 0, 0, fallbackAlpha];
  if (s === "transparent") return [0, 0, 0, 0];
  if (s.startsWith("color-mix(") && s.endsWith(")")) {
    const inner = s.slice("color-mix(".length, -1);
    const args = splitTopLevelCommas(inner);
    if (args.length === 3) {
      const a = parseColorMixStop(args[1]!);
      const b = parseColorMixStop(args[2]!);
      const p1 = a.pct ?? (b.pct === null ? 50 : Math.max(0, 100 - b.pct));
      const p2 = b.pct ?? (a.pct === null ? 50 : Math.max(0, 100 - a.pct));
      const sum = p1 + p2;
      if (sum <= 0) return [0, 0, 0, 0];
      const w1 = p1 / sum;
      const w2 = p2 / sum;
      const alphaScale = Math.min(1, sum / 100);
      const c1 = parseCssColorToRgba(a.color, 1);
      const c2 = parseCssColorToRgba(b.color, 1);
      const outA = (c1[3] * w1 + c2[3] * w2) * alphaScale;
      if (outA <= 0.0001) return [0, 0, 0, 0];
      const r = ((c1[0] * c1[3] * w1 + c2[0] * c2[3] * w2) * alphaScale) / outA;
      const g = ((c1[1] * c1[3] * w1 + c2[1] * c2[3] * w2) * alphaScale) / outA;
      const bl = ((c1[2] * c1[3] * w1 + c2[2] * c2[3] * w2) * alphaScale) / outA;
      return [clamp01(r), clamp01(g), clamp01(bl), clamp01(outA)];
    }
  }
  if (s.startsWith("#")) {
    const hex = s.slice(1);
    if (!/^[0-9a-f]+$/.test(hex) || ![3, 4, 6, 8].includes(hex.length)) return black;
    const full = hex.length <= 4 ? hex.replaceAll(/./g, (c) => c + c) : hex;
    const n = (i: number) => Number.parseInt(full.slice(i, i + 2), 16) / 255;
    return [n(0), n(2), n(4), full.length === 8 ? n(6) : fallbackAlpha];
  }
  const m = /^([a-z]+)\(([^)]*)\)$/.exec(s);
  if (!m) return black;
  const parts = m[2]!
    .replaceAll("/", " / ")
    .split(/[\s,]+/)
    .filter(Boolean);
  const slash = parts.indexOf("/");
  const colorParts = slash === -1 ? parts : parts.slice(0, slash);
  const alphaToken =
    slash === -1 ? (colorParts.length === 4 ? colorParts[3] : undefined) : parts[slash + 1];
  const alpha = alphaToken === undefined ? fallbackAlpha : clamp01(component(alphaToken, 1));
  const v = colorParts.slice(0, 3);
  if (v.length < 3 || v.some((t) => Number.isNaN(Number.parseFloat(t)))) return black;
  switch (m[1]) {
    case "rgb":
    case "rgba":
      return [
        clamp01(component(v[0]!, 255) / 255),
        clamp01(component(v[1]!, 255) / 255),
        clamp01(component(v[2]!, 255) / 255),
        alpha,
      ];
    case "hsl":
    case "hsla": {
      const [r, g, b] = hslToRgb(
        ((Number.parseFloat(v[0]!) % 360) + 360) % 360,
        clamp01(component(v[1]!, 1) / (v[1]!.endsWith("%") ? 1 : 100)),
        clamp01(component(v[2]!, 1) / (v[2]!.endsWith("%") ? 1 : 100)),
      );
      return [r, g, b, alpha];
    }
    case "oklab": {
      const [r, g, b] = oklabToRgb(
        component(v[0]!, 1),
        component(v[1]!, 0.4),
        component(v[2]!, 0.4),
      );
      return [r, g, b, alpha];
    }
    case "oklch": {
      const hue = (Number.parseFloat(v[2]!) * Math.PI) / 180;
      const chroma = component(v[1]!, 0.4);
      const [r, g, b] = oklabToRgb(
        component(v[0]!, 1),
        chroma * Math.cos(hue),
        chroma * Math.sin(hue),
      );
      return [r, g, b, alpha];
    }
    default:
      return black;
  }
}

/** WGSL for a theme-switch kind, or `null` for `"none"` and `"fade"`. */
export function resolveTransitionShader(kind: ThemeSwitchKind): string | null {
  switch (kind) {
    case "none":
    case "fade":
      return null;
    case "dissolve":
    case "radial-wipe":
      return TRANSITION_SHADERS[kind].source;
    default: {
      const exhaustive: never = kind;
      return exhaustive;
    }
  }
}
