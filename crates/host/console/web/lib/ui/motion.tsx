// Shared transitions, press feedback and hit-target expansion.

import type { JSX, StyleProp, TextProps, TextStyle, ViewStyle } from "nsh";
import {
  cleanup,
  createAnimatedValue,
  effect,
  reduceMotion,
  ScreenTransition,
  shadersAvailable,
  signal,
  split,
  Text,
  untracked,
  View,
} from "nsh";

import {
  animate as animateValue,
  colors,
  motion as themeMotion,
  type MotionSpringSpec,
  press,
  terminal,
  type Timing,
} from "./theme";
import { inkClass, joinClass } from "./look";
import { type Live, read } from "./utils";

/**
 * The named scale steps of the motion recipes: a leading glyph growing out of nothing (`grow`),
 * a chip popping in (`pop`), a swapped mark dipping between layers (`swap`), and a step mark
 * swelling as it becomes current or done (`swell`). Recipes read these names instead of writing
 * their own numbers, so two entrances with the same intent share one amount.
 */
export const motionScale = {
  grow: 0.5,
  pop: 0.9,
  swap: 0.86,
  swell: 1.08,
} as const;

/**
 * The named vertical rises in points: a new list row entering from below (`mount`), and a rolled
 * figure entering from where its next value came from (`roll`).
 */
export const motionRise = {
  mount: 6,
  roll: 10,
} as const;

/**
 * A theme's motion role as a CSS transition: the two properties a `transitionProperty` needs, for
 * the feedback the CSS states own — a thumb's `scale` under `hover:` and `active:` — because an
 * animated value and a CSS transition cannot both drive one view's transform.
 *
 * A role gives its own duration and its curve as `cubic-bezier`. A named curve
 * (`Easing.out(Easing.cubic)`) has no CSS spelling, so it falls back to `ease-out`.
 * A spring uses NSH's `spring()` timing, which settles on its own, so it sets no duration.
 * Under reduced motion every transition is instant: the property is switched off and the duration
 * is explicitly zero, leaving only instant opacity changes.
 */
export function cssMotion(
  m: Timing,
  spring?: MotionSpringSpec,
): {
  transitionProperty?: ViewStyle["transitionProperty"];
  transitionDuration?: number;
  transitionTimingFunction?: ViewStyle["transitionTimingFunction"];
} {
  if (reduceMotion()) return { transitionProperty: "none", transitionDuration: 0 };
  if (spring) {
    return { transitionTimingFunction: themeMotion.springCss(spring) };
  }
  const curve = m.timingFunction;
  return {
    transitionDuration: m.duration,
    transitionTimingFunction: Array.isArray(curve)
      ? `cubic-bezier(${curve.join(", ")})`
      : "ease-out",
  };
}

/** A preset's enter/leave as CSS transitions and frame looks: `style` runs the enter timing, `starting` is the first frame from `motion.enterSpec`, `ending` the exit look with `motion.exitSpec`'s timing. */
export function presetFrameStyles(
  name: Parameters<typeof themeMotion.preset>[0],
  options?: {
    readonly side?: "top" | "bottom" | "left" | "right";
    readonly distance?: number;
    readonly fromScale?: number;
  },
): { style: ViewStyle; starting?: ViewStyle; ending?: ViewStyle } {
  if (terminal || reduceMotion()) return { style: {} };
  const preset = themeMotion.preset(name);
  const enter = themeMotion.enterSpec(name, options);
  const exit = themeMotion.exitSpec(
    name,
    options ? { side: options.side, distance: options.distance } : undefined,
  );
  const enterFrames = enter.keyframes;
  const exitFrames = exit.keyframes;
  if (!enterFrames || !exitFrames || Array.isArray(enterFrames) || Array.isArray(exitFrames)) {
    return { style: {} };
  }
  const num = (value: unknown): number | undefined => {
    if (typeof value === "number") return value;
    if (typeof value === "string") return Number(value);
    return undefined;
  };
  const frame = (frames: typeof enterFrames, at: 0 | 1): ViewStyle => {
    const transform: NonNullable<ViewStyle["transform"]> = [];
    const scale = num(frames.scale?.[at]);
    const translateX = num(frames.translateX?.[at]);
    const translateY = num(frames.translateY?.[at]);
    if (scale !== undefined) transform.push({ scale });
    if (translateX !== undefined) transform.push({ translateX });
    if (translateY !== undefined) transform.push({ translateY });
    const opacity = num(frames.opacity?.[at]);
    return {
      ...(opacity !== undefined ? { opacity } : {}),
      ...(transform.length > 0 ? { transform } : {}),
      ...(preset.fromBlur > 0 ? { filter: `blur(${preset.fromBlur}px)` } : {}),
    };
  };
  // motion: a droplet preset enters blurred; `filter` is only the preset's `fromBlur` entrance.
  const properties = preset.fromBlur > 0 ? "opacity, transform, filter" : "opacity, transform";
  return {
    style: themeMotion.presetTransition(name, properties),
    starting: frame(enterFrames, 0),
    ending: {
      ...frame(exitFrames, 1),
      ...themeMotion.presetTransition(name, properties, true),
    },
  };
}

/** The property groups NSH's transition utilities name: `transition-colors`, `-opacity`, `-transform`, `-shadow`. */
export type MotionProperty = "colors" | "opacity" | "transform" | "shadow";

/**
 * A theme motion role as a class for a node that takes only classes: `transition-<property>
 * duration-[…] ease-…`, off under reduced motion. `property` is one of NSH's property groups, or
 * several of them: a node keeps only its last `transition-*` class, so the groups a node eases go
 * in one call, which names them all as `transition` (colors, opacity, shadow, transform and filter)
 * on one timing. NSH has no arbitrary `transition-[…]` list, and `all` is never meant. A named curve
 * has no CSS spelling, so it falls back to `ease-out` as `cssMotion` does; a spring is not
 * expressible in a class either.
 */
export function motionClass(
  property: MotionProperty | readonly MotionProperty[],
  timing: Timing = themeMotion.instant,
): string {
  const groups = typeof property === "string" ? [property] : property;
  const utility = groups.length === 1 ? `transition-${groups[0]}` : "transition";
  const curve = timing.timingFunction;
  const ease = Array.isArray(curve) ? `ease-[cubic-bezier(${curve.join(",")})]` : "ease-out";
  return `${utility} duration-[${timing.duration}ms] ${ease} motion-reduce:transition-none`;
}

/**
 * A looping theme animation as an inline style: the spinner's `spin`, or the `pulse` of a skeleton
 * and a pending title, over the theme's `motion.spin` / `motion.pulse`, still under reduced motion.
 * At `LOOP_FRAME_RATE`: a loop runs for as long as it shows, and a small one looks the same there.
 */
export function loopMotionStyle(name: "spin" | "pulse"): ViewStyle {
  if (reduceMotion()) return {};
  const timing = name === "spin" ? themeMotion.spin : themeMotion.pulse;
  return {
    animationName: name,
    animationDuration: timing.duration,
    animationTimingFunction: timing.cssTimingFunction ?? "linear",
    animationIterationCount: "infinite",
    animationFrameRate: LOOP_FRAME_RATE,
  };
}

/** The frames a second a small loop (a turn, a pulse) asks for; without it a ProMotion screen runs at 120. */
const LOOP_FRAME_RATE = 30;

/**
 * A `style`'s transition for a press's sink: `transform`, and `also` (more
 * of CSS's property names the control's states change, as
 * `"background-color, opacity"`) alike, over the theme's `motion.presets.press.timing`
 * (falling back to `motion.instant`).
 */
export function pressTransition(also?: string): ViewStyle {
  const spring = themeMotion.pressSpring;
  return {
    transitionProperty: also ? `${also}, transform` : "transform",
    ...cssMotion(themeMotion.pressTiming, spring && !reduceMotion() ? spring : undefined),
  };
}

/**
 * The transition a button's press and its states share: the properties they change (the fill, the
 * edge, the shadow and the opacity) eased over the theme's press timing, with the sink.
 * `Button`, `Toggle` and a `Pagination` item all wear it.
 */
export function buttonStateTransition(): ViewStyle {
  // motion: box-shadow is a button's elevation and eases with its fill and edge.
  return pressTransition("background-color, border-color, box-shadow, opacity");
}

/** Options of `pressSink`. */
interface PressSinkOptions {
  /** How far this press sinks, over the theme's: an app's own depth (a big picture at 80%). */
  readonly scale?: Live<number | undefined>;
  /** Use the theme's `press.compactScale`: a small control sinks deeper than a button. */
  readonly compact?: boolean;
  /** More CSS properties the control's states change, eased with the sink. */
  readonly also?: string;
}

/**
 * A press that sinks a control (default: the theme's `press.scale`, 97%; `compact`: its
 * `press.compactScale`, 90%; none with reduced motion). A theme that draws no press
 * (`press.scale` of 1, as shadcn's flat surfaces do) scales nothing, whichever scale a control
 * asks for; the theme's `press.translateX` / `translateY` move it either way. `scale` may
 * be a function (a signal), read where the press is drawn. Spread `activeStyle` into the control's `activeStyle` (after its own pressed shade) and `transition`
 * into its `style` (`pressTransition(also)`).
 */
export function pressSink(o?: PressSinkOptions): {
  readonly activeStyle: ViewStyle;
  readonly transition: ViewStyle;
} {
  return {
    get activeStyle(): ViewStyle {
      if (reduceMotion()) return {};
      const travel: NonNullable<ViewStyle["transform"]> = [];
      if (press.translateX !== 0) travel.push({ translateX: press.translateX });
      if (press.translateY !== 0) travel.push({ translateY: press.translateY });
      if (press.scale === 1) return travel.length > 0 ? { transform: travel } : {};
      const sink =
        o?.scale !== undefined
          ? (read(o.scale) ?? press.scale)
          : o?.compact
            ? press.compactScale
            : press.scale;
      return { transform: [{ scale: sink }, ...travel] };
    },
    get transition(): ViewStyle {
      return pressTransition(o?.also);
    },
  };
}

/**
 * The compact press sink as a class, for a node that takes only classes (an editor's task box,
 * a choice mark inside a pressed row): `group-active:scale-[…]` over `press.compactScale`, and
 * nothing at all when the theme does not press. Pair it with
 * `motionClass("transform", motion.pressTiming)`.
 */
export function compactSinkClass(state: "active" | "group-active" = "active"): string {
  if (press.scale === 1) return "";
  return `${state}:scale-[${press.compactScale}]`;
}

/**
 * A shake that plays when `tick` changes to a new number (a second submit, a second wrong code).
 * The first value does not play, and a return to `undefined` does not either, so a field that
 * becomes valid stays still. `play("shake")` already does nothing when the user asks for less
 * motion.
 *
 * The shake's shape is `nsh`'s own preset; its duration and easing come from the theme's
 * `motion.shake`.
 *
 * It returns the style to call where the field draws it (`style={shake.style()}`): a component's
 * body runs once, so only the style an expression builds is read again when the shake starts and
 * ends. At rest it is `null`, so a quiet field has no transform at all. `playing()` says whether
 * it is under way, for a control that holds its press until the field has answered. `plays()` is
 * how many shakes the tick has started: the shake can begin and end inside the step that pressed,
 * so a control that reports the rejection reads the count rather than the transform.
 */
export function createRejectShake(tick: () => number | undefined): {
  style: () => ViewStyle | null;
  playing: () => boolean;
  plays: () => number;
} {
  const offset = createAnimatedValue(0);
  const shaking = signal(false);
  const played = signal(0);
  let seen: number | undefined;
  let ready = false;
  // Each shake owns the flag until a newer one starts: a fast second rejection must not be
  // cleared by the first shake finishing. A newer shake starts from wherever the offset is.
  let generation = 0;
  const weights = [0.1, 0.2, 0.2, 0.2, 0.2, 0.1] as const;
  async function run(gen: number) {
    const timing = themeMotion.shake;
    const current = (await offset.stop()).value;
    if (gen !== generation) return;
    // `nsh`'s Shake shape, mirrored to reverse first when interrupted on the other side.
    const targets = current > 0 ? [8, -8, 8, -8, 4, 0] : [-8, 8, -8, 8, -4, 0];
    for (let i = 0; i < targets.length; i++) {
      const result = await animateValue(offset, targets[i], {
        duration: timing.duration * weights[i],
        timingFunction: timing.timingFunction,
      });
      if (!result.finished || gen !== generation) return;
    }
    if (gen === generation) shaking.set(false);
  }
  effect(() => {
    const next = tick();
    if (!ready) {
      ready = true;
      seen = next;
      return;
    }
    if (next === undefined || next === seen) {
      seen = next;
      return;
    }
    seen = next;
    if (reduceMotion()) return;
    const current = ++generation;
    shaking.set(true);
    played.update((count) => count + 1);
    void run(current);
  });
  return {
    style: () => (shaking() ? { transform: [{ translateX: offset }] } : null),
    playing: () => shaking(),
    plays: () => played(),
  };
}

/**
 * A figure that rolls to its next value: up when `value` grows, down when it shrinks, over the
 * theme's `motion.fast`. The native number field keeps its own glyphs and caret, so the
 * roll is the text beside it (upstream's ticker), not the field. The first value is already there.
 * With reduced motion the next value replaces this one in place.
 */
export function Roll(
  props: Omit<TextProps, "children"> & {
    value: number;
    style?: StyleProp<TextStyle>;
    children: string;
  },
) {
  const [, rest] = split(props, ["value", "class", "style", "children"]);
  const offset = createAnimatedValue(0);
  const opacity = createAnimatedValue(1);
  const shown = signal(props.value);
  let active = false;
  let generation = 0;
  effect(() => {
    const next = props.value;
    const at = shown();
    if (next === at) return;
    shown.set(next);
    if (reduceMotion()) {
      generation++;
      active = false;
      offset.set(0);
      opacity.set(1);
      return;
    }
    // A settled value enters from `away`; an interrupted roll continues from where it is and
    // reverses toward the resting value instead of snapping back to `away`.
    if (!active) {
      const away = next > at ? motionRise.roll : -motionRise.roll;
      offset.set(away);
      opacity.set(0);
    }
    const mine = ++generation;
    active = true;
    const timing = themeMotion.fast;
    void Promise.all([animateValue(offset, 0, timing), animateValue(opacity, 1, timing)]).then(
      (results) => {
        if (mine === generation && results.every((result) => result.finished)) active = false;
      },
    );
  });
  return (
    // The default ink is a class, so a caller's `class` (a muted value) wins over it.
    <Text
      {...rest}
      class={joinClass(inkClass(colors.foreground), props.class)}
      style={[props.style ?? null, { transform: [{ translateY: offset }], opacity }]}
    >
      {props.children}
    </Text>
  );
}

/**
 * A cross-fade between two mutually exclusive marks (a check and a dash, a chip and a spinner):
 * the old one fades out dipping slightly in scale while the new one fades in from the same dip.
 * Both layers share one cell, so the layout keeps the union of their sizes. A change during a
 * transition continues from the current progress instead of restarting. Reduce motion and the
 * terminal replace the mark at once.
 */
export function Swap(props: {
  /** The current mark's key in `items`. */
  value: string | number | boolean | null;
  /** The marks by key; the current one and the outgoing one are drawn, each in its own layer. */
  items: Readonly<Record<string, JSX.Element | null>>;
  /** Over `motion.fast`. */
  timing?: Timing;
  /** Scale the outgoing layer dips to and the incoming one starts from. Default
   * `motionScale.swap` (0.86); use 1 for a pure opacity cross-fade (a skeleton giving way to
   * content). */
  fromScale?: number;
  style?: StyleProp<ViewStyle>;
  testID?: string;
}) {
  const key = () => (props.value === null ? "null" : String(props.value));
  const timing = props.timing ?? themeMotion.fast;
  const progress = createAnimatedValue(1);
  const shown = signal(key());
  const outgoing = signal<string | undefined>(undefined);
  let seen = key();
  let active = false;
  let generation = 0;
  cleanup(() => {
    void progress.stop();
  });
  effect(() => {
    const next = key();
    if (next === seen) return;
    const previous = shown();
    seen = next;
    if (next === previous) return;
    if (terminal || reduceMotion()) {
      generation++;
      active = false;
      progress.set(1);
      outgoing.set(undefined);
      shown.set(next);
      return;
    }
    // Mid-transition the old incoming mark becomes the outgoing one; progress stays where it is
    // so the new mark enters from the current mix instead of jumping to its first frame.
    if (!active) progress.set(0);
    active = true;
    outgoing.set(previous);
    shown.set(next);
    const mine = ++generation;
    void animateValue(progress, 1, timing).then((result) => {
      if (mine === generation && result.finished) {
        active = false;
        outgoing.set(undefined);
      }
    });
  });
  const dip = props.fromScale ?? motionScale.swap;
  const outOpacity = progress.interpolate({ inputRange: [0, 1], outputRange: [1, 0] });
  const inOpacity = progress;
  const outScale = progress.interpolate({ inputRange: [0, 1], outputRange: [1, dip] });
  const inScale = progress.interpolate({ inputRange: [0, 1], outputRange: [dip, 1] });
  const layer: ViewStyle = { gridColumnStart: 1, gridRowStart: 1 };
  return (
    <View
      testID={props.testID}
      style={[
        { display: "grid", alignItems: "center", justifyContent: "center" },
        props.style ?? null,
      ]}
    >
      <If when={outgoing() !== undefined}>
        <View
          testID={props.testID ? `${props.testID}-out` : undefined}
          style={[{ ...layer, opacity: outOpacity, transform: [{ scale: outScale }] }]}
        >
          {() => (outgoing() === undefined ? null : (props.items[outgoing()!] ?? null))}
        </View>
      </If>
      <View
        testID={props.testID ? `${props.testID}-in` : undefined}
        style={[{ ...layer, opacity: inOpacity, transform: [{ scale: inScale }] }]}
      >
        {() => props.items[key()] ?? null}
      </View>
    </View>
  );
}

/**
 * The entrance of a row added to a list that is already on screen: it fades in rising a few
 * points, over `motion.base`. Rows drawn with the list, and every row under reduced motion or in
 * the terminal, show at once and hold no animated values. `enabled` is read once, as the row is
 * made: the list says whether it has been drawn yet.
 */
export function mountEnter(o?: {
  /** Vertical travel in points; positive rises from below. Default `motionRise.mount` (6). */
  readonly offsetY?: number;
  /** Over `motion.base`. */
  readonly timing?: Timing;
  /** Whether this row is new to a list already drawn. */
  readonly enabled?: () => boolean;
}): () => ViewStyle | null {
  const run = !terminal && !reduceMotion() && untracked(() => o?.enabled?.() ?? true);
  if (!run) return () => null;
  const opacity = createAnimatedValue(0);
  const offsetY = createAnimatedValue(o?.offsetY ?? motionRise.mount);
  const timing = o?.timing ?? themeMotion.base;
  cleanup(() => {
    void opacity.stop();
    void offsetY.stop();
  });
  effect(() => {
    untracked(() => {
      void Promise.all([animateValue(opacity, 1, timing), animateValue(offsetY, 0, timing)]);
    });
  });
  return () => ({ opacity, transform: [{ translateY: offsetY }] });
}

/**
 * Props of `ThemeTransition`. `value` is what `ScreenTransition` watches: a string, a number or a
 * boolean, because that is the identity a screen transition compares.
 */
export interface ThemeTransitionProps {
  /** Identity of the screen being shown. A change runs the active theme's switch. */
  readonly value: string | number | boolean;
  /** Length of the transition in milliseconds. Defaults to the theme's `themeSwitch.duration`. */
  readonly duration?: number;
}

/**
 * The active theme's screen transition when `value` changes. A theme that switches with `"none"`,
 * and the terminal, draw nothing. Where a GPU shader is available the theme's WGSL runs; otherwise
 * the platform cross-fades.
 */
export function ThemeTransition(props: ThemeTransitionProps) {
  return (
    <>
      {() => {
        const sw = themeMotion.themeSwitch;
        if (sw.kind === "none" || terminal) return null;
        if (sw.shader && shadersAvailable()) {
          return (
            <ScreenTransition
              value={props.value}
              source={sw.shader}
              duration={props.duration ?? sw.duration}
              fallback="fade"
            />
          );
        }
        return (
          <ScreenTransition
            value={props.value}
            duration={props.duration ?? sw.duration}
            fallback="fade"
          />
        );
      }}
    </>
  );
}
