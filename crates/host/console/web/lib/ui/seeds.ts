/**
 * Theme seeds: a few continuous knobs a sparse patch can turn, so a brand tweak ("squarer
 * corners", "tighter controls", "faster motion") moves a whole family of related values at once
 * instead of restating every `metrics` / `controls` slot (`docs/theme.md`).
 *
 * A seed is derived from the spec the patch already inherits — the extended theme after
 * `expandParadigm` — so the theme keeps its own proportions and deltas. Seeds are authoring
 * shorthand like `paradigm`: they are not stored on the resolved `ThemeSpec`.
 */
import type {
  ControlsSpec,
  MotionSpec,
  SlotCorner,
  ThemeSpec,
  TieredOrFlat,
  TimingSpec,
} from "./spec";

/** Continuous knobs for a sparse theme patch. Omitted seeds leave their family alone. */
export interface ThemeSeeds {
  /** Control corner radius (`tokens.radius.control`). */
  readonly radius?: number;
  /** The `md` control height; a number changes only the pointer tier, an object states each tier. */
  readonly controlHeight?: number | { readonly pointer?: number; readonly touch?: number };
  /** The `motion.base` duration, in ms. */
  readonly duration?: number;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function assertFinite(path: string, value: number): void {
  if (!Number.isFinite(value)) {
    throw new RangeError(`seeds.${path} must be a finite number (got ${value})`);
  }
}

/**
 * A slot corner plus the radius delta, floored at 0. References (`"control"`, `"container"`) follow
 * the radii they name, so they stay put; `"full"` is a shape, not a radius, so it stays put too.
 * Both a tiered pair and a per-size table (`sm` / `md` / `lg`) move only their numeric leaves.
 */
function shiftCorner(value: TieredOrFlat<SlotCorner>, delta: number): TieredOrFlat<SlotCorner> {
  if (typeof value === "number") return Math.max(0, value + delta);
  if (isRecord(value)) {
    const out: Record<string, unknown> = {};
    for (const [key, leaf] of Object.entries(value)) {
      out[key] = typeof leaf === "number" ? Math.max(0, leaf + delta) : leaf;
    }
    return out as unknown as TieredOrFlat<SlotCorner>;
  }
  return value;
}

/**
 * Every control corner, walked rather than listed so a new `SlotCorner` field cannot be missed:
 * all of them are named `corner` or `cell`, and no other control value is (`size`, `box`,
 * `height`, `width`, `inset`, …). A `Tiered` pair moves on both sides.
 */
function shiftCorners(node: unknown, delta: number): unknown {
  if (!isRecord(node)) return node;
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(node)) {
    if (key === "corner" || key === "cell") {
      out[key] = shiftCorner(value as TieredOrFlat<SlotCorner>, delta);
    } else {
      out[key] = shiftCorners(value, delta);
    }
  }
  return out;
}

function withRadius(spec: ThemeSpec, seed: number): ThemeSpec {
  assertFinite("radius", seed);
  if (seed < 0) throw new RangeError(`seeds.radius must be >= 0 (got ${seed})`);

  const { control, container, modal, curve } = spec.tokens.radius;
  const delta = seed - control;
  return {
    ...spec,
    tokens: {
      ...spec.tokens,
      radius: {
        control: seed,
        container: Math.max(0, container + delta),
        modal: Math.max(0, modal + delta),
        curve,
      },
    },
    controls: shiftCorners(spec.controls, delta) as ControlsSpec,
  };
}

const HEIGHT_STEPS = ["sm", "md", "lg"] as const;
type ControlTier = "pointer" | "touch";

interface TierSeeds {
  readonly pointer?: number;
  readonly touch?: number;
}

function withControlHeight(spec: ThemeSpec, seed: number | TierSeeds): ThemeSpec {
  const seeds: TierSeeds = typeof seed === "number" ? { pointer: seed } : seed;
  if (seeds.pointer !== undefined) assertFinite("controlHeight.pointer", seeds.pointer);
  if (seeds.touch !== undefined) assertFinite("controlHeight.touch", seeds.touch);

  const height = { ...spec.metrics.height };
  for (const tier of ["pointer", "touch"] as const) {
    const md = seeds[tier];
    if (md === undefined) continue;
    const current = spec.metrics.height[tier];
    const delta = md - current.md;
    // `md` is the seed; `sm` / `lg` keep this theme's distance from `md`.
    height[tier] = { sm: current.sm + delta, md, lg: current.lg + delta };
  }

  const fail = (
    tier: ControlTier,
    step: (typeof HEIGHT_STEPS)[number],
    value: number,
    why: string,
  ) => {
    throw new RangeError(`seeds.controlHeight: metrics.height.${tier}.${step}=${value} ${why}`);
  };
  for (const tier of ["pointer", "touch"] as const) {
    const steps = height[tier];
    for (const step of HEIGHT_STEPS) {
      const value = steps[step];
      if (!Number.isInteger(value) || value % 4 !== 0) {
        fail(tier, step, value, "is not on the 4pt grid");
      }
      if (step === "sm" && value < 16) {
        fail(tier, step, value, "must be >= 16");
      }
    }
  }
  for (const step of HEIGHT_STEPS) {
    if (height.touch[step] < height.pointer[step]) {
      fail(
        "touch",
        step,
        height.touch[step],
        `< metrics.height.pointer.${step}=${height.pointer[step]} (touch must be >= pointer)`,
      );
    }
  }

  return { ...spec, metrics: { ...spec.metrics, height } };
}

/** A duration that stays a whole millisecond, at least 1; a theme switch's 0 stays 0. */
const scaleDuration = (duration: number, factor: number): number =>
  duration === 0 ? 0 : Math.max(1, Math.round(duration * factor));

const scaleTiming = (timing: TimingSpec, factor: number): TimingSpec => ({
  duration: scaleDuration(timing.duration, factor),
  easing: timing.easing,
});

function withDuration(spec: ThemeSpec, seed: number): ThemeSpec {
  assertFinite("duration", seed);
  if (seed <= 0) throw new RangeError(`seeds.duration must be > 0 (got ${seed})`);

  const { motion } = spec;
  const factor = seed / motion.base.duration;
  const presets: MotionSpec["presets"] = {
    ...motion.presets,
    themeSwitch: {
      ...motion.presets.themeSwitch,
      duration: scaleDuration(motion.presets.themeSwitch.duration, factor),
    },
  };
  return {
    ...spec,
    motion: {
      ...motion,
      instant: scaleTiming(motion.instant, factor),
      fast: scaleTiming(motion.fast, factor),
      base: scaleTiming(motion.base, factor),
      slow: scaleTiming(motion.slow, factor),
      slower: scaleTiming(motion.slower, factor),
      // Springs are physics, not time: they keep their own parameters.
      presets,
    },
  };
}

/**
 * Derive a spec's seeded families from `base`. Called by `defineTheme` and `inheritedSpec` after
 * `expandParadigm` and before the patch's own L2 fields, so those still win.
 */
export function applySeeds(base: ThemeSpec, seeds: ThemeSeeds | undefined): ThemeSpec {
  if (seeds === undefined) return base;
  let spec = base;
  if (seeds.radius !== undefined) spec = withRadius(spec, seeds.radius);
  if (seeds.controlHeight !== undefined) spec = withControlHeight(spec, seeds.controlHeight);
  if (seeds.duration !== undefined) spec = withDuration(spec, seeds.duration);
  return spec;
}
