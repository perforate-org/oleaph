/**
 * Motion timings, springs, enter presets, transitions and animated-value helpers.
 */
import type {
  AnimatedValue,
  Easing as EasingCurve,
  MotionSpec as NshMotionSpec,
  ViewStyle,
} from "nsh";
import { computed, createAnimatedValue, Easing, effect, reduceMotion } from "nsh";

import { resolveTransitionShader } from "../effects";
import { EASING_BEZIERS } from "../schema";
import type { MotionSpringSpec, SpringRole, ThemeSwitchKind, TimingSpec } from "../spec";
import { readNumberToken } from "./colors";
import { activeSpec, cache } from "./state";

/** CSS easing function string for a theme timing role. */
type CssTimingFunction = "linear" | `cubic-bezier(${number}, ${number}, ${number}, ${number})`;

/** Timing curve configuration ready for NSH `animate()` or CSS transitions. */
export interface Timing {
  readonly duration: number;
  readonly timingFunction: EasingCurve;
  /** The same easing as a CSS `animation-timing-function` / `transition-timing-function` value. */
  readonly cssTimingFunction?: CssTimingFunction;
}

const EASINGS: Record<keyof typeof EASING_BEZIERS, EasingCurve> = {
  linear: Easing.linear,
  "out-cubic": Easing.out(Easing.cubic),
  "in-cubic": Easing.in(Easing.cubic),
  "in-out-cubic": Easing.inOut(Easing.cubic),
  standard: Easing.bezier(0.2, 0, 0, 1),
  "soft-settle": Easing.bezier(0.22, 1, 0.36, 1),
  "emphasized-decelerate": Easing.bezier(0.05, 0.7, 0.1, 1),
  "emphasized-accelerate": Easing.bezier(0.3, 0, 0.8, 0.15),
  decelerate: Easing.bezier(0, 0, 0, 1),
  accelerate: Easing.bezier(1, 0, 1, 1),
  "point-to-point": Easing.bezier(0.55, 0.55, 0, 1),
};

function resolveTiming(spec: TimingSpec, duration = spec.duration): Timing {
  const [x1, y1, x2, y2] = EASING_BEZIERS[spec.easing];
  const cssTimingFunction: CssTimingFunction =
    spec.easing === "linear" ? "linear" : `cubic-bezier(${x1}, ${y1}, ${x2}, ${y2})`;
  return {
    duration,
    timingFunction: EASINGS[spec.easing],
    cssTimingFunction,
  };
}

const motionRole = (
  read: () => TimingSpec,
  durationRole?: MotionTimingRole | (() => MotionTimingRole | undefined),
): Timing => {
  const current = computed(() => {
    const spec = read();
    const role = typeof durationRole === "function" ? durationRole() : durationRole;
    return resolveTiming(
      spec,
      role ? readNumberToken(`duration-${role}`, spec.duration) : spec.duration,
    );
  });
  return {
    get duration() {
      return current().duration;
    },
    get timingFunction() {
      return current().timingFunction;
    },
    get cssTimingFunction() {
      return current().cssTimingFunction;
    },
  };
};

type MotionTimingRole = "instant" | "fast" | "base" | "slow" | "slower";
type MotionPresetName = "popoverEnter" | "dialogEnter";

/** A leaving element plays one step faster than its entrance. */
const EXIT_ROLE: Record<MotionTimingRole, MotionTimingRole> = {
  instant: "instant",
  fast: "instant",
  base: "fast",
  slow: "base",
  slower: "slow",
};

type EasingName = keyof typeof EASING_BEZIERS;

/**
 * A leaving element accelerates away: each theme curve's accelerating twin, so a platform keeps
 * its own family (Material's emphasized pair, WinUI's decelerate / accelerate).
 */
const EXIT_EASING: Record<EasingName, EasingName> = {
  linear: "linear",
  "out-cubic": "in-cubic",
  "in-cubic": "in-cubic",
  "in-out-cubic": "in-cubic",
  "soft-settle": "in-cubic",
  standard: "emphasized-accelerate",
  "emphasized-decelerate": "emphasized-accelerate",
  "emphasized-accelerate": "emphasized-accelerate",
  decelerate: "accelerate",
  accelerate: "accelerate",
  "point-to-point": "accelerate",
};

/** Exit timing role for an entrance timing role. */
export function exitRole(role: MotionTimingRole): MotionTimingRole {
  return EXIT_ROLE[role];
}
type EnterSide = "top" | "bottom" | "left" | "right";

/**
 * The spring a preset asks for. `true` is `motion.spring`; a role is that named spring,
 * falling back to `motion.spring` when the role is unset. Reduced motion asks for none.
 */
function resolveSpringSetting(
  setting: boolean | SpringRole | undefined,
): MotionSpringSpec | undefined {
  if (!setting || reduceMotion()) return undefined;
  if (setting === true) return activeSpec().motion.spring ?? undefined;
  return motion.springOf(setting);
}

/**
 * One preset as an NSH `MotionSpec`: the enter, or with `exit` the same keyframes run backwards on
 * the preset's exit timing (one role faster, the role's accelerating curve, no spring).
 */
function presetSpec(
  name: MotionPresetName,
  options:
    | { readonly side?: EnterSide; readonly distance?: number; readonly fromScale?: number }
    | undefined,
  exit: boolean,
): NshMotionSpec {
  const p = motion.preset(name);
  if (reduceMotion()) {
    return { duration: 0, keyframes: { opacity: [1, 1] } };
  }
  const distance = options?.distance ?? Math.abs(p.fromY);
  const fromScale = options?.fromScale ?? p.fromScale;
  const side = options?.side ?? (p.fromY < 0 ? "top" : "bottom");
  const away =
    options?.side !== undefined
      ? side === "top" || side === "left"
        ? distance
        : -distance
      : p.fromY !== 0
        ? p.fromY < 0
          ? -distance
          : distance
        : -distance;
  const axis = side === "top" || side === "bottom" ? "translateY" : "translateX";
  const frames = (from: number, to: number): [number, number] => (exit ? [to, from] : [from, to]);
  const timing = exit ? motion[p.exitRole] : p.timing;
  return {
    duration: timing.duration,
    easing: exit
      ? EASINGS[EXIT_EASING[activeSpec().motion[p.exitRole].easing]]
      : timing.timingFunction,
    ...(!exit && p.spring ? { spring: p.spring } : {}),
    keyframes: {
      opacity: frames(0, 1),
      ...(fromScale === 1 ? {} : { scale: frames(fromScale, 1) }),
      ...(away === 0 ? {} : { [axis]: frames(away, 0) }),
    },
  };
}

/** Motion timing channels, optional spring, CSS transition helper, and enter/indicator presets. */
export const motion = {
  instant: motionRole(() => activeSpec().motion.instant, "instant"),
  fast: motionRole(() => activeSpec().motion.fast, "fast"),
  base: motionRole(() => activeSpec().motion.base, "base"),
  slow: motionRole(() => activeSpec().motion.slow, "slow"),
  slower: motionRole(() => activeSpec().motion.slower, "slower"),
  /** Press sink timing (`presets.press.timing`), falling back to `motion.instant`. */
  pressTiming: motionRole(
    () => activeSpec().motion.presets.press?.timing ?? activeSpec().motion.instant,
    () => (activeSpec().motion.presets.press?.timing ? undefined : "instant"),
  ),
  /** Looping spinner rotation. */
  spin: motionRole(() => activeSpec().motion.presets.spin),
  /** Looping pulse (skeletons, pending titles, streaming carets). */
  pulse: motionRole(() => activeSpec().motion.presets.pulse),
  /** Indeterminate bar sweep, back and forth across the track. */
  sweep: motionRole(() => activeSpec().motion.presets.sweep),
  /** Attention shake for rejected input. */
  shake: motionRole(() => activeSpec().motion.presets.shake),
  get spring(): MotionSpringSpec | undefined {
    return activeSpec().motion.spring ?? undefined;
  },
  /** Named spring, or `motion.spring` when the role is omitted or that role is unset. */
  springOf(role?: SpringRole): MotionSpringSpec | undefined {
    const spec = activeSpec().motion;
    const roleSpring = role ? spec.springs?.[role] : undefined;
    if (roleSpring) return roleSpring;
    return spec.spring ?? undefined;
  },
  /** NSH `transitionTimingFunction: spring(...)`. Mass 1 (the default) is omitted. */
  springCss(spring: MotionSpringSpec): `spring(${string})` {
    if (spring.mass === undefined || spring.mass === 1) {
      return `spring(${spring.stiffness}, ${spring.damping})`;
    }
    return `spring(${spring.stiffness}, ${spring.damping}, ${spring.mass})`;
  },
  /** Resolved reveal spring (`presets.reveal`), or `undefined` when the theme asks for none. */
  get revealSpring(): MotionSpringSpec | undefined {
    return resolveSpringSetting(activeSpec().motion.presets.reveal?.spring);
  },
  /** Resolved press spring (`presets.press`), or `undefined` when the theme asks for none. */
  get pressSpring(): MotionSpringSpec | undefined {
    return resolveSpringSetting(activeSpec().motion.presets.press?.spring);
  },
  preset(name: MotionPresetName) {
    const m = activeSpec().motion;
    const p = m.presets[name];
    const reduced = reduceMotion();
    return {
      fromScale: reduced ? 1 : p.fromScale,
      fromY: reduced ? 0 : p.fromY,
      /** Blur radius in points the preset starts from (`0` for none). NSH has no blur channel, so the surface applies it as `filter`. */
      fromBlur: reduced ? 0 : (p.fromBlur ?? 0),
      role: p.timing,
      /** Timing role the exit plays on: one step faster than the entrance. */
      exitRole: exitRole(p.timing),
      timing: motion[p.timing],
      spring: resolveSpringSetting(p.spring),
    };
  },
  /** Build an NSH `MotionSpec` from a named theme enter preset, honoring `reduceMotion()` and `spring`. */
  enterSpec(
    name: MotionPresetName,
    options?: {
      readonly side?: EnterSide;
      readonly distance?: number;
      readonly fromScale?: number;
    },
  ): NshMotionSpec {
    return presetSpec(name, options, false);
  },
  /**
   * The exit of a preset: the enter run backwards one timing step faster, with no spring (a
   * spring settles slowly, and a leaving surface should be gone quickly).
   */
  exitSpec(
    name: MotionPresetName,
    options?: { readonly side?: EnterSide; readonly distance?: number },
  ): NshMotionSpec {
    return presetSpec(name, options, true);
  },
  /** Timing & optional spring used when switch/tab/segmented indicators glide between states. */
  get indicatorGlide(): { readonly timing: Timing; readonly spring: MotionSpringSpec | undefined } {
    const g = activeSpec().motion.presets.indicatorGlide;
    return {
      timing: motion[g.timing],
      spring: resolveSpringSetting(g.spring),
    };
  },
  /** Transition policy when switching runtime themes (`selectTheme`). */
  get themeSwitch(): {
    readonly kind: ThemeSwitchKind;
    readonly duration: number;
    readonly shader: string | null;
  } {
    if (reduceMotion()) return { kind: "none", duration: 0, shader: null };
    const sw = activeSpec().motion.presets.themeSwitch;
    return {
      kind: sw.kind,
      duration: sw.duration,
      shader: resolveTransitionShader(sw.kind),
    };
  },
  /**
   * CSS transition for a named enter preset: enter runs on the preset's timing (and spring, when
   * it asks for one); exit runs one role faster on the accelerating twin curve, with no spring.
   */
  presetTransition(name: MotionPresetName, properties: string, exit = false): ViewStyle {
    if (reduceMotion()) return { transitionProperty: "none" };
    const preset = motion.preset(name);
    if (exit) {
      const timing = activeSpec().motion[preset.exitRole];
      const [x1, y1, x2, y2] = EASING_BEZIERS[EXIT_EASING[timing.easing]];
      return {
        transitionProperty: properties,
        transitionDuration: readNumberToken(`duration-${preset.exitRole}`, timing.duration),
        transitionTimingFunction: `cubic-bezier(${x1}, ${y1}, ${x2}, ${y2})`,
      };
    }
    return motion.transition(properties, preset.role, preset.spring);
  },
  transition(
    properties: string,
    role: MotionTimingRole | "press" = "instant",
    spring?: MotionSpringSpec,
  ): ViewStyle {
    if (reduceMotion()) return { transitionProperty: "none" };
    const m = cache();
    const key = spring
      ? `${properties}|spring:${spring.stiffness}:${spring.damping}:${spring.mass ?? 1}`
      : `${properties}|${role}`;
    const cached = m.transitions.get(key);
    if (cached !== undefined) return cached;
    let out: ViewStyle;
    if (spring) {
      out = {
        transitionProperty: properties,
        transitionTimingFunction: motion.springCss(spring),
      };
    } else {
      const pressTiming = role === "press" ? activeSpec().motion.presets.press?.timing : undefined;
      const spec =
        role === "press" ? (pressTiming ?? activeSpec().motion.instant) : activeSpec().motion[role];
      const durationRole = role === "press" ? (pressTiming ? undefined : "instant") : role;
      const [x1, y1, x2, y2] = EASING_BEZIERS[spec.easing];
      out = {
        transitionProperty: properties,
        transitionDuration: durationRole
          ? readNumberToken(`duration-${durationRole}`, spec.duration)
          : spec.duration,
        transitionTimingFunction: `cubic-bezier(${x1}, ${y1}, ${x2}, ${y2})`,
      };
    }
    m.transitions.set(key, out);
    return out;
  },
};

/** Drive `AnimatedValue` toward `to` over `config` (`spring` takes precedence when provided; lands immediately if `reduceMotion()`). */
export function animate(
  value: AnimatedValue,
  to: number,
  config: Timing & { readonly spring?: MotionSpringSpec } = motion.base,
): Promise<{ finished: boolean }> {
  if (reduceMotion()) {
    value.set(to);
    return Promise.resolve({ finished: true });
  }
  if (config.spring) {
    return value.spring(to, config.spring);
  }
  return value.timing(to, { duration: config.duration, easing: config.timingFunction });
}

/** Reactive animated value that transitions whenever `target()` changes discreetly. */
export function follow(target: () => number, config: Timing = motion.fast): AnimatedValue {
  const initial = target();
  const v = createAnimatedValue(initial);
  let shown = initial;
  effect(() => {
    const next = target();
    if (next === shown) return;
    shown = next;
    void animate(v, next, config);
  });
  return v;
}
