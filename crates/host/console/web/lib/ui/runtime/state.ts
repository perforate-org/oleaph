/**
 * The active theme and the per-theme memo tables every runtime module derives from.
 */
import type { Theme, ViewStyle } from "nsh";
import {
  accentColor,
  colorScheme,
  computed,
  effect,
  pixelRatio,
  platform,
  reduceMotion,
  setTheme,
  shadersAvailable,
  signal,
} from "nsh";

import { withAccent, withSystemAccent } from "../accent";
import { clampIntensity, DEFAULT_MATERIAL_INTENSITY } from "../materials";
import { presetTheme } from "../preset";
import type {
  AccentChoice,
  AppTheme,
  ElevationScale,
  ModeOrFlat,
  SurfaceLayer,
  SurfaceSpec,
  ThemeSpec,
  TieredOrFlat,
  WindowBackdrop,
} from "../spec";
import type { ResolvedControlMap } from "./controls";
import type { ResolvedSurface } from "./surfaces";

/** Terminal idiom metrics (`16x8` character grid points). */
export const terminal = platform.idiom === "terminal";
export const TERMINAL_ROW = 16;
export const TERMINAL_COLUMN = 8;
export const TERMINAL_GAP = 24;

/** Active input tier fixed for the run: `"pointer"` on desktop, `"touch"` elsewhere. */
export const tier: "pointer" | "touch" = platform.desktop ? "pointer" : "touch";

/** Reactive dark-mode flag. */
export const isDark = () => colorScheme() !== "light";

const selected = signal<AppTheme | null>(null);

/** Active runtime `AppTheme` (`selectTheme`), or the build-time preset when `null`, with the system
 * accent applied when the theme follows it. */
export const activeTheme = (): AppTheme =>
  withSystemAccent(selected() ?? presetTheme, systemAccent());

/** Active `ThemeSpec` (reactive). */
export const activeSpec = (): ThemeSpec => activeTheme().spec;

const chosenIntensity = signal<number>(DEFAULT_MATERIAL_INTENSITY);

/**
 * Set the app-wide material intensity, 0 (clear) to 1 (thick); `0.5` is the material table's own
 * values. It scales every surface's own `intensity`; popups, dialogs and tooltips keep the opacity
 * their text needs at any value, while chrome and dock rely on the app to check contrast.
 */
export function setMaterialIntensity(value: number): void {
  chosenIntensity.set(clampIntensity(value));
}

/** The app-wide material intensity now. */
export function materialIntensity(): number {
  return chosenIntensity();
}

const declaredBackdrop = signal<WindowBackdrop>("none");

/**
 * Declare the window material the app's window was created with (`nsh.json`'s `window.backdrop`).
 * A window material shows only where the app declared one and the active theme asks for one.
 */
export function declareWindowBackdrop(backdrop: WindowBackdrop): void {
  declaredBackdrop.set(backdrop);
}

/** The active theme's window material, or `"none"` when it asks for none. */
export function windowBackdrop(): WindowBackdrop {
  return activeSpec().window?.backdrop ?? "none";
}

/** The declared window material, for the surface ladder. */
export function declaredWindowBackdrop(): WindowBackdrop {
  return declaredBackdrop();
}

/**
 * The platform's accent, read only where it is the user's own setting. On the web it is the
 * browser's `AccentColor`, which a page cannot tell apart from the browser default, so a theme there
 * keeps its own primary. `null` also on iOS and the terminal, where NSH reports none.
 */
function systemAccent(): string | null {
  return platform.os === "web" ? null : accentColor();
}

let selectedTheme: AppTheme | null = null;
/** The theme whose `theme.json` was last handed to `setTheme`; `null` is the build-time preset. */
let applied: AppTheme | null = null;

/**
 * Hand NSH the compiled tokens of `theme` (or the preset) under the current system accent. The
 * preset untouched by the accent is `setTheme(null)`; nothing is set when the result is unchanged.
 */
function applyTokens(theme: AppTheme | null): void {
  const effective = withSystemAccent(theme ?? presetTheme, systemAccent());
  const next = theme === null && effective === presetTheme ? null : effective;
  if (next === applied) return;
  applied = next;
  setTheme(next ? (next.theme as unknown as Theme) : null);
}

/**
 * Switch the active theme at runtime (`null` restores the build-time preset). `accent` is where its
 * primary comes from instead of what the theme states (`spec.accent`): its own palette, the
 * platform's accent, or a colour; `null` keeps what it states.
 */
export function selectTheme(theme: AppTheme | null, accent: AccentChoice | null = null): void {
  const base = theme ?? presetTheme;
  const chosen = accent === null ? base : withAccent(base, accent);
  const next = chosen === base ? theme : chosen;
  selectedTheme = next;
  applyTokens(next);
  selected.set(next);
}

// The system accent reaches the class tokens too: this runs once at start (a preset that follows the
// system takes it from the first frame) and again whenever the platform's accent changes.
effect(() => {
  void systemAccent();
  applyTokens(selectedTheme);
});

/** Current runtime theme ID, or `null` when showing the build-time preset. */
export function currentTheme(): string | null {
  const theme = selected();
  return theme === null ? null : theme.id;
}

/**
 * Everything a derived theme value depends on besides the spec: the selected theme, the light/dark
 * scheme, the material intensity, reduced motion, and the screen's density (a stroke is resolved to whole device pixels, so
 * moving the window to another screen redraws it). The epoch carries them as one number, so a
 * getter reads one signal to stay subscribed and knows when its memo tables are stale. Deriving a
 * theme value costs a full surface compile plus color resolution; a committed tree reads thousands
 * of them per switch, so each is computed once per theme instead of once per read.
 */
let epochs = 0;
const epoch = computed(() => {
  void selected();
  void declaredBackdrop();
  void chosenIntensity();
  void systemAccent();
  void colorScheme();
  void reduceMotion();
  void shadersAvailable();
  void pixelRatio();
  return ++epochs;
});

/** Resolved controls by slot, typed per slot so `control()` needs no assertion. */
type CachedControls = { [K in keyof ResolvedControlMap]?: ResolvedControlMap[K] };

interface Memo {
  readonly tokens: Map<string, unknown>;
  readonly aliases: Map<string, string>;
  readonly colors: Map<string, string | null>;
  readonly tints: Map<string, string>;
  readonly charts: Map<number, string>;
  readonly surfaces: Map<string, ResolvedSurface>;
  readonly merged: WeakMap<SurfaceSpec, SurfaceLayer>;
  readonly controls: CachedControls;
  readonly washes: Map<string, ViewStyle>;
  readonly transitions: Map<string, ViewStyle>;
  readonly metrics: Map<string, unknown>;
  scale?: ElevationScale;
}

const newMemo = (): Memo => ({
  tokens: new Map(),
  aliases: new Map(),
  colors: new Map(),
  tints: new Map(),
  charts: new Map(),
  surfaces: new Map(),
  merged: new WeakMap(),
  controls: {},
  washes: new Map(),
  transitions: new Map(),
  metrics: new Map(),
});

let memo: Memo = newMemo();
let memoEpoch = -1;

/** Memo tables for the active theme, empty again after a theme, appearance, or motion change. */
export function cache(): Memo {
  const current = epoch();
  if (current !== memoEpoch) {
    memoEpoch = current;
    memo = newMemo();
  }
  return memo;
}

/** The active appearance of a value written either once or per appearance. */
export function readMode<T>(val: ModeOrFlat<T>): T {
  if (typeof val === "object" && val !== null && "light" in val && "dark" in val) {
    return isDark() ? val.dark : val.light;
  }
  return val as T;
}

/** The active input tier's value, written either once or per tier. */
export function readTiered<T>(val: TieredOrFlat<T>): T {
  if (typeof val === "object" && val !== null && "pointer" in val && "touch" in val) {
    return val[tier];
  }
  return val as T;
}
