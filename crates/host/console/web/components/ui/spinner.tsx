// Work in progress of unknown length.

import type { CanvasRenderingContext2D, ViewProps, ViewStyle } from "nsh";
import { Canvas, split, View } from "nsh";

import { alpha, control, iconSize } from "../../lib/ui/theme";
import { joinClass, lookClasses } from "../../lib/ui/look";
import { loopMotionStyle } from "../../lib/ui/motion";

/** A spinner's size, on the theme's icon tiers: the ring's diameter is `iconSize`'s `sm`, `md` or
 * `lg` (12 / 16 / 20 points with a pointer, 16 / 20 / 24 on a touch screen). */
export type SpinnerSize = "sm" | "md" | "lg";

/** A spinner's props: its size and tint, plus every view prop (`style`, `class`, `testID`, the accessibility ones), spread on the ring. */
export type SpinnerProps = Omit<ViewProps, "children"> & {
  /** The theme's icon tier (default `md`): `sm` 12, `md` 16, `lg` 20 points with a
   * pointer (16 / 20 / 24 on a touch screen).
   * @default "md"
   */
  size?: SpinnerSize;
  /** The ring's diameter in points, for a place that needs an exact size over the scale's. */
  diameter?: number;
  /** The moving arc's color (the theme's text, a tone); the ring behind it follows the `spinner`
   * recipe's `trackOpacity`: an arc at that much of the tone where the theme states one, and an arc
   * alone where it states `0`. */
  tint: string;
};

/**
 * A ring turning with its top arc in `tint`: work going on. Its diameter is `diameter` when given,
 * else the theme's icon tier named by `size`; the stroke is that diameter over `STROKE_SHARE`, no
 * thinner than `MIN_STROKE`; whether a ring shows behind the arc is the `spinner` recipe's
 * `trackOpacity` to say. It stands still when the user asks for less motion.
 */
export function Spinner(props: SpinnerProps) {
  const [, rest] = split(props, [
    "size",
    "diameter",
    "tint",
    "class",
    "classList",
    "style",
    "accessibilityLiveRegion",
    "accessibilityState",
  ]);
  const diameter = () =>
    props.diameter ??
    (props.size === "sm" ? iconSize.sm : props.size === "lg" ? iconSize.lg : iconSize.md);
  const stroke = () => Math.max(MIN_STROKE, diameter() / STROKE_SHARE);
  // The ring's stroke and colors are classes, so an app's `class` restyles them; its size and
  // turn stay styles.
  const shape = () => control("spinner").shape;
  const look = () => lookClasses(spinnerShape(shape(), diameter(), stroke(), props.tint));
  return (
    <View
      {...rest}
      accessibilityLiveRegion={props.accessibilityLiveRegion ?? "polite"}
      accessibilityState={{ busy: true, ...props.accessibilityState }}
      class={joinClass(look().class, props.class)}
      classList={props.classList}
      style={[look().rest, props.style ?? null]}
    >
      <If when={shape() !== "ring"}>
        <Canvas
          style={{ width: diameter(), height: diameter() }}
          draw={(cx) =>
            shape() === "arc"
              ? drawArc(cx, diameter(), stroke(), props.tint)
              : drawPetals(cx, diameter(), stroke(), props.tint)
          }
        />
      </If>
    </View>
  );
}

// Private helpers & looks

/** The thinnest a ring's stroke gets, in points: below it the arc stops reading as a turn. */
const MIN_STROKE = 1.5;

/** The ring's diameter divided by this is its stroke: a stroke at 40 points, the size it is drawn at
 * most, so a smaller ring thins down to `MIN_STROKE` and no further. */
const STROKE_SHARE = 8;

/** The color of the ring behind the arc: the tone at the `spinner` recipe's `trackOpacity`,
 * transparent where the theme draws no ring. */
function grooveColor(tint: string): string {
  const opacity = control("spinner").trackOpacity;
  return opacity <= 0 ? "transparent" : alpha(tint, opacity);
}

/** The ring: `diameter` across, its top arc in `tint`, turning unless motion is reduced. */
function spinnerRing(diameter: number, stroke: number, tint: string): ViewStyle {
  return {
    width: diameter,
    height: diameter,
    borderRadius: diameter / 2,
    borderWidth: stroke,
    borderColor: grooveColor(tint),
    borderTopColor: tint,
    ...loopMotionStyle("spin"),
  };
}

/** The outer view of a drawn spinner (`arc` or `petals`): the canvas fills it and it turns. */
function spinnerDrawn(diameter: number): ViewStyle {
  return {
    width: diameter,
    height: diameter,
    ...loopMotionStyle("spin"),
  };
}

/** The spinner's outer look for the theme's shape. */
function spinnerShape(
  shape: "ring" | "arc" | "petals",
  diameter: number,
  stroke: number,
  tint: string,
): ViewStyle {
  if (shape === "ring") return spinnerRing(diameter, stroke, tint);
  return spinnerDrawn(diameter);
}

type SpinnerCanvas = CanvasRenderingContext2D;

/** WinUI's ProgressRing: a round-capped three-quarter arc over the recipe's groove. */
function drawArc(cx: SpinnerCanvas, diameter: number, stroke: number, tint: string): void {
  const center = diameter / 2;
  const radius = Math.max(0, (diameter - stroke) / 2);
  const groove = grooveColor(tint);
  cx.lineWidth = stroke;
  cx.lineCap = "round";
  if (groove !== "transparent") {
    cx.strokeStyle = groove;
    cx.beginPath();
    cx.arc(center, center, radius, 0, Math.PI * 2);
    cx.stroke();
  }
  cx.strokeStyle = tint;
  cx.beginPath();
  cx.arc(center, center, radius, -Math.PI / 2, -Math.PI / 2 + (Math.PI * 2 * 3) / 4);
  cx.stroke();
}

/** Apple's activity indicator: twelve round-capped radial spokes; the clockwise turn leads with the
 * solid spoke and the trail fades counter-clockwise behind it toward 0.15. */
function drawPetals(cx: SpinnerCanvas, diameter: number, stroke: number, tint: string): void {
  const center = diameter / 2;
  const inner = diameter * 0.23;
  const outer = Math.max(inner, diameter / 2 - stroke / 2);
  const petals = 12;
  cx.lineWidth = stroke;
  cx.lineCap = "round";
  for (let i = 0; i < petals; i++) {
    const angle = -Math.PI / 2 - (i * Math.PI * 2) / petals;
    const opacity = 1 - 0.85 * (i / (petals - 1));
    cx.strokeStyle = alpha(tint, opacity);
    cx.beginPath();
    cx.moveTo(center + Math.cos(angle) * inner, center + Math.sin(angle) * inner);
    cx.lineTo(center + Math.cos(angle) * outer, center + Math.sin(angle) * outer);
    cx.stroke();
  }
}
