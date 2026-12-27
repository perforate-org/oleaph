/**
 * The pure color codec shared by the theme runtime and the theme scripts:
 * - sRGB <-> OKLCH conversions (`oklchToRgb`, `rgbToOklch`, `oklchColor`, `oklchText`, `parseColor`,
 *   `toOklchText`, `oklch`, `css`, `over`, `mix`, `withAlpha`)
 * - CSS `var(--name)` and `color-mix(in srgb, ...)` resolution (`varsOf`, `resolveColour`, `sameColour`)
 * - CSS Color 5 relative `oklch(from {token} …)` parsing and evaluation (`parseRelativeOklch`,
 *   `evaluateRelativeOklch`, `replaceRelativeColors`)
 */

/** A color as 8-bit sRGB channels (possibly fractional, before they are written), plus alpha 0–1 when it is not opaque. */
export interface Rgb {
  r: number;
  g: number;
  b: number;
  /** 0–1; absent when opaque. */
  a?: number;
}

/** A color in OKLCH: `l` 0–1, `c` ≥ 0, `h` in degrees. */
interface Oklch {
  l: number;
  c: number;
  h: number;
}

const gamma = (linear: number) =>
  linear <= 0.0031308 ? 12.92 * linear : 1.055 * linear ** (1 / 2.4) - 0.055;

const linear = (channel: number) =>
  channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;

const clamp = (value: number) => Math.min(1, Math.max(0, value));
const hex2 = (value: number) => Math.round(value).toString(16).padStart(2, "0");

/** OKLCH (`l` 0–1, `c` ≥ 0, `h` degrees, `a` 0–1) to 8-bit sRGB channels. */
function oklchToRgb(l: number, c: number, h: number, a = 1): Rgb {
  const hue = (h * Math.PI) / 180;
  const A = c * Math.cos(hue);
  const B = c * Math.sin(hue);
  const l_ = l + 0.3963377774 * A + 0.2158037573 * B;
  const m_ = l - 0.1055613458 * A - 0.0638541728 * B;
  const s_ = l - 0.0894841775 * A - 1.291485548 * B;
  const L = l_ ** 3;
  const M = m_ ** 3;
  const S = s_ ** 3;
  const channel = (x: number) => Math.round(clamp(gamma(x)) * 255);
  return {
    r: channel(4.0767416621 * L - 3.3077115913 * M + 0.2309699292 * S),
    g: channel(-1.2684380046 * L + 2.6097574011 * M - 0.3413193965 * S),
    b: channel(-0.0041960863 * L - 0.7034186147 * M + 1.707614701 * S),
    ...(a < 1 ? { a } : {}),
  };
}

/** 8-bit sRGB channels to OKLCH; a grey (chroma under a millionth) has no hue and is written `0`. */
export function rgbToOklch({ r, g, b }: Rgb): Oklch {
  const [R, G, B] = [r, g, b].map((channel) => linear(clamp(channel / 255)));
  const l_ = Math.cbrt(0.4122214708 * R + 0.5363325363 * G + 0.0514459929 * B);
  const m_ = Math.cbrt(0.2119034982 * R + 0.6806995451 * G + 0.1073969566 * B);
  const s_ = Math.cbrt(0.0883024619 * R + 0.2817188376 * G + 0.6299787005 * B);
  const L = 0.2104542553 * l_ + 0.793617785 * m_ - 0.0040720468 * s_;
  const A = 1.9779984951 * l_ - 2.428592205 * m_ + 0.4505937099 * s_;
  const B2 = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.808675766 * s_;
  const c = Math.hypot(A, B2);
  const h = c < 1e-6 ? 0 : ((Math.atan2(B2, A) * 180) / Math.PI + 360) % 360;
  return { l: L, c, h };
}

/** `value` to `places` decimals, trailing zeros dropped and `-0` written `0` (as the theme writes numbers). */
function fixed(value: number, places: number): string {
  const text = (value === 0 ? 0 : value).toFixed(places);
  const trimmed = text.includes(".") ? text.replace(/0+$/, "").replace(/\.$/, "") : text;
  return trimmed === "-0" ? "0" : trimmed;
}

/**
 * `oklch(l c h)` or `oklch(l c h / a)`: the form the theme files write a color in. L and C keep
 * five decimals, H three, alpha three; a round trip through these lands on the same 8-bit
 * channels for every sRGB color (`color.test.ts`).
 */
export function oklchColor(l: number, c: number, h: number, a = 1): string {
  const args = `${fixed(l, 5)} ${fixed(c, 5)} ${fixed(h, 3)}`;
  return a >= 1 ? `oklch(${args})` : `oklch(${args} / ${fixed(a, 3)})`;
}

/** A color the codec holds (8-bit sRGB channels) as the theme files write it: canonical `oklch()`. */
export function oklchText(rgb: Rgb): string {
  const { l, c, h } = rgbToOklch(rgb);
  return oklchColor(l, c, h, rgb.a ?? 1);
}

/** `#rrggbb`, or `rgba(r,g,b,a)` when translucent: the sRGB form, for a report or a test. */
export function css({ r, g, b, a }: Rgb): string {
  if (a === undefined) return `#${hex2(r)}${hex2(g)}${hex2(b)}`;
  return `rgba(${Math.round(r)},${Math.round(g)},${Math.round(b)},${Number(a.toFixed(3))})`;
}

/** The names the theme files write instead of a color with channels. */
const NAMED: Record<string, [number, number, number, number]> = {
  transparent: [0, 0, 0, 0],
  black: [0, 0, 0, 1],
  white: [255, 255, 255, 1],
};

/** `<number>`, `<number>%` (as a fraction) or, for a hue, `<number>` with an angle's unit. */
function amount(text: string): number | undefined {
  const percent = /^([\d.]+)%$/.exec(text);
  if (percent) return Number(percent[1]) / 100;
  return /^-?[\d.]+$/.test(text) ? Number(text) : undefined;
}

const DEGREES: Record<string, number> = { deg: 1, grad: 0.9, rad: 180 / Math.PI, turn: 360 };

function angle(text: string): number | undefined {
  const unit = /^(-?[\d.]+)(deg|grad|rad|turn)$/.exec(text);
  if (unit) return Number(unit[1]) * DEGREES[unit[2]!]!;
  return /^-?[\d.]+$/.test(text) ? Number(text) : undefined;
}

/** The `c1 c2 c3 / a` of a color function: comma or space separated, alpha after a slash or as a fourth. */
function channels(args: string): { parts: string[]; a: number } | undefined {
  const slash = args.split("/");
  if (slash.length > 2) return undefined;
  const [main, after] = [slash[0]!, slash[1]];
  const parts = main.includes(",")
    ? main.split(",").map((part) => part.trim())
    : main.trim().split(/\s+/);
  if (parts.length < 3 || parts.length > 4) return undefined;
  const alphaText = after?.trim() || (parts.length === 4 ? parts[3] : undefined);
  const a = alphaText === undefined ? 1 : amount(alphaText);
  if (a === undefined) return undefined;
  return { parts: parts.slice(0, 3), a: clamp(a) };
}

/** An `oklch()` color's coordinates, before they are packed to 8 bits. */
function parseOklch(value: string): (Oklch & { a: number }) | undefined {
  const match = /^oklch\(([^()]*)\)$/i.exec(value.trim());
  if (!match) return undefined;
  const read = channels(match[1]!);
  if (!read) return undefined;
  const l = amount(read.parts[0]!);
  const c = amount(read.parts[1]!);
  const h = angle(read.parts[2]!);
  if (l === undefined || c === undefined || h === undefined) return undefined;
  return { l, c, h, a: read.a };
}

/** `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()` / `rgba()` (comma or space), `oklch()`, and the three names above. */
export function parseColor(value: string): Rgb {
  const text = value.trim();
  const named = NAMED[text.toLowerCase()];
  if (named) {
    const [r, g, b, a] = named;
    return { r, g, b, ...(a < 1 ? { a } : {}) };
  }
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.exec(text);
  if (hex) {
    const digits = hex[1]!;
    const wide =
      digits.length <= 4
        ? digits.split("").map((digit) => digit + digit)
        : Array.from({ length: digits.length / 2 }, (_, i) => digits.slice(i * 2, i * 2 + 2));
    const [r, g, b, a] = wide.map((part) => Number.parseInt(part, 16)) as [
      number,
      number,
      number,
      number | undefined,
    ];
    return { r, g, b, ...(a !== undefined && a !== 255 ? { a: a / 255 } : {}) };
  }
  const fn = /^([a-z-]+)\(([^()]*)\)$/i.exec(text);
  if (fn) {
    const name = fn[1]!.toLowerCase();
    const args = fn[2]!;
    if (name === "oklch") {
      const color = parseOklch(text);
      if (!color) throw new Error(`not an oklch() color: ${value}`);
      return oklchToRgb(color.l, color.c, color.h, color.a);
    }
    if (name === "rgb" || name === "rgba") {
      const read = channels(args);
      if (!read) throw new Error(`not an rgb() color: ${value}`);
      const [r, g, b] = read.parts.map((part) => {
        const n = amount(part);
        if (n === undefined) throw new Error(`not an rgb() color: ${value}`);
        return part.endsWith("%") ? Math.round(n * 255) : n;
      }) as [number, number, number];
      return { r, g, b, ...(read.a < 1 ? { a: read.a } : {}) };
    }
  }
  throw new Error(`not a color: ${value} (hex, rgb(), oklch(), ${Object.keys(NAMED).join(", ")})`);
}

/** White ink for a dark fill (`readableForeground`). */
const FG_LIGHT = "oklch(1 0 0)";

/** Near-black ink for a light fill (`readableForeground`). */
const FG_DARK = "oklch(0.205 0 0)";

/** WCAG relative luminance of an opaque sRGB color. */
export function luminance(color: string): number {
  const { r, g, b } = parseColor(color);
  const channel = (value: number) => {
    const c = value / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
}

/** WCAG contrast ratio between two opaque colors (1–21). */
export function contrastRatio(a: string, b: string): number {
  const la = luminance(a);
  const lb = luminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/** The readable foreground for `background`: white or near-black, whichever contrasts more. */
export function readableForeground(background: string): string {
  return contrastRatio(background, FG_LIGHT) >= contrastRatio(background, FG_DARK)
    ? FG_LIGHT
    : FG_DARK;
}

/** The color literals of a theme value: hex, `rgb()` / `rgba()`, `oklch()`, and the named colors. */
const LITERAL = new RegExp(
  [
    String.raw`#(?:[0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{4}|[0-9a-f]{3})(?![\w-])`,
    String.raw`\b(?:rgba?|oklch)\([^()]*\)`,
    String.raw`\b(?:transparent|black|white)\b`,
  ].join("|"),
  "gi",
);

/**
 * Every color in `text` as canonical `oklch()`: what a theme value holds once converted, so a
 * gradient, a shadow, a `color-mix()` and a plain token all carry the same form. `transparent`
 * (a keyword, not a color with channels) and `var()` stay as they are, and an `oklch()` already
 * written is normalized (not quantized to 8 bits): the same numbers, the same order.
 */
export function toOklchText(text: string): string {
  return text.replace(LITERAL, (literal) => {
    if (literal.toLowerCase() === "transparent" || /^oklch\(\s*from\b/i.test(literal))
      return literal;
    const parsed = parseOklch(literal);
    if (parsed) return oklchColor(parsed.l, parsed.c, parsed.h, parsed.a);
    return oklchText(parseColor(literal));
  });
}

/** `oklch(l c h)` or `oklch(l c h / a)` (alpha a percentage or 0–1) to `#rrggbb` / `rgba(…)`. */
export function oklch(value: string): string {
  const match = /^oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*(?:\/\s*([\d.]+)(%?)\s*)?\)$/.exec(
    value.trim(),
  );
  if (!match) throw new Error(`not an oklch() color: ${value}`);
  const [l, c, h] = match.slice(1, 4).map(Number) as [number, number, number];
  const [alpha, percent] = match.slice(4);
  const a = alpha === undefined ? 1 : percent ? Number(alpha) / 100 : Number(alpha);
  return css(oklchToRgb(l, c, h, a));
}

/** `color` at `a` over `background`: what a translucent token composites to on it. */
export function over(color: string, background: string): string {
  const top = parseColor(color);
  const bottom = parseColor(background);
  const t = top.a ?? 1;
  const at = (from: number, to: number) => Math.round(from * t + to * (1 - t));
  return oklchText({ r: at(top.r, bottom.r), g: at(top.g, bottom.g), b: at(top.b, bottom.b) });
}

/** Half way from `from` to `to`, in 8-bit sRGB: the step between two tones. */
export function mix(from: string, to: string, t: number): string {
  const a = parseColor(from);
  const b = parseColor(to);
  if (a.a !== undefined || b.a !== undefined) throw new Error(`mix: a translucent color`);
  const at = (x: number, y: number) => Math.round(x + (y - x) * t);
  return oklchText({ r: at(a.r, b.r), g: at(a.g, b.g), b: at(a.b, b.b) });
}

/** `color` at opacity `a`, as `oklch(… / a)`. */
export function withAlpha(color: string, a: number): string {
  return oklchText({ ...parseColor(color), a });
}

/** Declarations keyed as CSS names them (`--name`), the way `var()` looks them up. */
export function varsOf(block: Record<string, string>): Record<string, string> {
  return Object.fromEntries(Object.entries(block).map(([key, value]) => [`--${key}`, value]));
}

/** Split on the commas that are not inside parentheses. */
function splitTopLevel(text: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let start = 0;
  for (let index = 0; index < text.length; index += 1) {
    const character = text[index];
    if (character === "(") depth += 1;
    else if (character === ")") depth -= 1;
    else if (character === "," && depth === 0) {
      parts.push(text.slice(start, index));
      start = index + 1;
    }
  }
  parts.push(text.slice(start));
  return parts.map((part) => part.trim());
}

/** Premultiplied sRGB interpolation (CSS Color 5): `t` of `from`, the rest of `to`. */
function mixSrgb(from: Rgb, to: Rgb, t: number): Rgb {
  const [aFrom, aTo] = [from.a ?? 1, to.a ?? 1];
  const a = t * aFrom + (1 - t) * aTo;
  const channel = (x: number, y: number) => (a === 0 ? 0 : (t * aFrom * x + (1 - t) * aTo * y) / a);
  return {
    r: channel(from.r, to.r),
    g: channel(from.g, to.g),
    b: channel(from.b, to.b),
    ...(a < 1 ? { a } : {}),
  };
}

/** `value` with every `var(--name)` replaced by its value in `vars`; a name that does not resolve is reported and kept. */
function substitute(
  value: string,
  vars: Record<string, string>,
  onMissing: (name: string) => void,
  seen = new Set<string>(),
): string {
  return value.replaceAll(/var\((--[a-z0-9-]+)\)/g, (_, name: string) => {
    const next = vars[name];
    if (next === undefined || seen.has(name)) {
      onMissing(name);
      return `var(${name})`;
    }
    return substitute(next, vars, onMissing, new Set([...seen, name]));
  });
}

/** A colour as the renderer paints it: relative `oklch(from {token} …)` and `{token}` / `var()` against `vars`, `color-mix(in srgb, …)` mixed, or a plain colour. */
export function resolveColour(
  value: string,
  vars: Record<string, string>,
  onMissing: (name: string) => void = () => {},
): Rgb {
  const kept: string[] = [];
  const tokenValue = (name: string): string | undefined => {
    const raw = vars[`--${name}`] ?? vars[name];
    if (raw === undefined) {
      onMissing(`--${name}`);
      return undefined;
    }
    return substitute(raw, vars, onMissing, new Set([`--${name}`]));
  };
  const relative = replaceRelativeColors(value.trim(), tokenValue, (expression) => {
    kept.push(expression);
    return `\uE000${kept.length - 1}\uE001`;
  });
  const substituted = substitute(relative, vars, onMissing).replaceAll(
    /\{([a-z0-9-]+)\}/g,
    (whole, name: string) => tokenValue(name) ?? whole,
  );
  const text = substituted.replaceAll(
    /\uE000(\d+)\uE001/g,
    (_, index: string) => kept[Number(index)]!,
  );
  const mixFn = /^color-mix\(in srgb,(.*)\)$/i.exec(text);
  if (!mixFn) return parseColor(text);

  const parts = splitTopLevel(mixFn[1]!);
  if (parts.length !== 2) throw new Error(`not a two-colour color-mix: ${value}`);
  const read = (part: string) => {
    const percent = /(\d+(?:\.\d+)?)%$/.exec(part);
    return {
      colour: resolveColour(percent ? part.slice(0, -percent[0].length) : part, vars, onMissing),
      weight: percent ? Number(percent[1]) / 100 : undefined,
    };
  };
  const [first, second] = parts.map(read) as [
    { colour: Rgb; weight: number | undefined },
    { colour: Rgb; weight: number | undefined },
  ];
  // A percentage on one colour is the other's remainder; a percentage on both is a ratio; on
  // neither, an even mix.
  const weight =
    first.weight !== undefined && second.weight !== undefined
      ? first.weight / (first.weight + second.weight)
      : (first.weight ?? (second.weight !== undefined ? 1 - second.weight : 0.5));
  return mixSrgb(first.colour, second.colour, clamp(weight));
}

/** Whether two resolved colours land on the same pixels (one 8-bit step of slack, and 0.005 of alpha). */
export function sameColour(a: Rgb, b: Rgb): boolean {
  return (
    Math.abs(a.r - b.r) <= 1 &&
    Math.abs(a.g - b.g) <= 1 &&
    Math.abs(a.b - b.b) <= 1 &&
    Math.abs((a.a ?? 1) - (b.a ?? 1)) <= 0.005
  );
}

/**
 * A token's value as OKLCH without quantizing an `oklch()` token to 8 bits: `oklch()`, hex and
 * `rgb()` / `rgba()` are understood; anything else (a `color-mix()`, a missing token) is `undefined`.
 */
export function parseOklchValue(value: string): (Oklch & { a: number }) | undefined {
  const text = value.trim();
  if (/^oklch\(/i.test(text)) return parseOklch(text);
  try {
    const rgb = parseColor(text);
    const converted = rgbToOklch(rgb);
    return { l: converted.l, c: converted.c, h: converted.h, a: rgb.a ?? 1 };
  } catch {
    return undefined;
  }
}

/** A keyword, a number, or `calc(<keyword> <op> <number>)` in a relative color's channel. */
type RelativeChannel =
  | { readonly kind: "keyword"; readonly name: "l" | "c" | "h" | "alpha" }
  | { readonly kind: "number"; readonly value: number }
  | {
      readonly kind: "calc";
      readonly name: "l" | "c" | "h" | "alpha";
      readonly op: "+" | "-" | "*";
      readonly value: number;
    };

/** A parsed `oklch(from {token} <L> <C> <H> [/ <A>])` relative color expression. */
interface RelativeOklch {
  readonly token: string;
  readonly l: RelativeChannel;
  readonly c: RelativeChannel;
  readonly h: RelativeChannel;
  readonly alpha?: RelativeChannel;
}

const NUMBER = String.raw`[-+]?(?:\d+(?:\.\d*)?|\.\d+)`;
const RELATIVE_NUMBER = new RegExp(`^${NUMBER}$`);
const RELATIVE_CALC = new RegExp(
  `^calc\\(\\s*(l|c|h|alpha)\\s*([+\\-*])\\s*(${NUMBER})\\s*\\)$`,
  "i",
);

function relativeChannel(text: string): RelativeChannel | undefined {
  const value = text.trim();
  const keyword = /^(l|c|h|alpha)$/i.exec(value);
  if (keyword)
    return { kind: "keyword", name: keyword[1]!.toLowerCase() as "l" | "c" | "h" | "alpha" };
  if (RELATIVE_NUMBER.test(value)) return { kind: "number", value: Number(value) };
  const calc = RELATIVE_CALC.exec(value);
  if (calc) {
    return {
      kind: "calc",
      name: calc[1]!.toLowerCase() as "l" | "c" | "h" | "alpha",
      op: calc[2] as "+" | "-" | "*",
      value: Number(calc[3]),
    };
  }
  return undefined;
}

/** Split `text` on whitespace that is not inside parentheses. */
function splitChannels(text: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let start = 0;
  for (let index = 0; index < text.length; index += 1) {
    const character = text[index]!;
    if (character === "(") depth += 1;
    else if (character === ")") depth -= 1;
    else if (/\s/.test(character) && depth === 0) {
      if (index > start) parts.push(text.slice(start, index));
      start = index + 1;
    }
  }
  if (text.length > start) parts.push(text.slice(start));
  return parts;
}

/** Parse one complete `oklch(from {token} <L> <C> <H> [/ <A>])` expression. */
export function parseRelativeOklch(expression: string): RelativeOklch | undefined {
  const whole = /^oklch\(\s*from\s+\{([a-z0-9-]+)\}\s+([\s\S]+)\)$/i.exec(expression.trim());
  if (!whole) return undefined;
  const token = whole[1]!;
  const tail = whole[2]!;
  let slash = -1;
  let depth = 0;
  for (let index = 0; index < tail.length; index += 1) {
    const character = tail[index]!;
    if (character === "(") depth += 1;
    else if (character === ")") depth -= 1;
    else if (character === "/" && depth === 0) {
      slash = index;
      break;
    }
  }
  const channelsText = (slash === -1 ? tail : tail.slice(0, slash)).trim();
  const alphaText = slash === -1 ? undefined : tail.slice(slash + 1).trim();
  const channelParts = splitChannels(channelsText);
  if (channelParts.length !== 3) return undefined;
  const [l, c, h] = channelParts.map(relativeChannel);
  if (!l || !c || !h) return undefined;
  const alpha = alphaText === undefined ? undefined : relativeChannel(alphaText);
  if (alphaText !== undefined && !alpha) return undefined;
  return { token, l, c, h, ...(alpha ? { alpha } : {}) };
}

function baseValue(name: "l" | "c" | "h" | "alpha", base: Oklch & { a: number }): number {
  return name === "alpha" ? base.a : base[name];
}

function channelValue(channel: RelativeChannel, base: Oklch & { a: number }): number {
  if (channel.kind === "keyword") return baseValue(channel.name, base);
  if (channel.kind === "number") return channel.value;
  const left = baseValue(channel.name, base);
  if (channel.op === "+") return left + channel.value;
  if (channel.op === "-") return left - channel.value;
  return left * channel.value;
}

/** Evaluate a parsed relative color against its token's OKLCH value, written as `oklch(…)`. */
export function evaluateRelativeOklch(
  expression: RelativeOklch,
  base: Oklch & { a: number },
): string {
  const l = clamp(channelValue(expression.l, base));
  const c = Math.max(0, channelValue(expression.c, base));
  const rawHue = channelValue(expression.h, base);
  const h = ((rawHue % 360) + 360) % 360;
  const a = clamp(expression.alpha ? channelValue(expression.alpha, base) : base.a);
  return oklchColor(l, c, h, a);
}

/**
 * Replace every relative `oklch(from {token} …)` expression in `value` (including inside a gradient
 * or shadow string) with its evaluated `oklch(…)` literal. An expression whose token is missing or
 * cannot be parsed is handed to `onUnresolved` (unchanged by default).
 */
export function replaceRelativeColors(
  value: string,
  read: (token: string) => string | undefined,
  onUnresolved: (expression: string) => string = (expression) => expression,
): string {
  let out = "";
  let index = 0;
  while (index < value.length) {
    const start = value.toLowerCase().indexOf("oklch(", index);
    if (start === -1) {
      out += value.slice(index);
      break;
    }
    let depth = 1;
    let end = -1;
    for (let cursor = start + "oklch(".length; cursor < value.length; cursor += 1) {
      if (value[cursor] === "(") depth += 1;
      else if (value[cursor] === ")") {
        depth -= 1;
        if (depth === 0) {
          end = cursor + 1;
          break;
        }
      }
    }
    if (end === -1) {
      out += value.slice(index);
      break;
    }
    const expression = value.slice(start, end);
    if (!/^oklch\(\s*from\s+\{/i.test(expression)) {
      out += value.slice(index, start + "oklch(".length);
      index = start + "oklch(".length;
      continue;
    }
    out += value.slice(index, start);
    const parsed = parseRelativeOklch(expression);
    const token = parsed ? read(parsed.token) : undefined;
    const base = token === undefined ? undefined : parseOklchValue(token);
    out += parsed && base ? evaluateRelativeOklch(parsed, base) : onUnresolved(expression);
    index = end;
  }
  return out;
}
