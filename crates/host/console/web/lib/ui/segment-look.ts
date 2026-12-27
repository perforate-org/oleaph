// The segmented track shared by the tab strip and the segmented control.

import type { ViewStyle } from "nsh";

import {
  CAPSULE_RADIUS,
  colors,
  control,
  controlHeight,
  feedback,
  font,
  iconSize,
  rounded,
  stroke,
} from "./theme";
import { disabledClass, enabledStateClass } from "./feedback";
import { inkClass, lookClasses, weightClass } from "./look";
import { controlSize, sidePadding } from "./sizes";
import { type Live, pointer, read } from "./utils";

/** A track's height: `controlHeight.sm`, `controlSize.tabs` for `md`, or `controlHeight.lg`. */
export type SegmentSize = "sm" | "md" | "lg";

/** The state a chosen segment is in: `selected` for a tab, `checked` for a radio. */
type ChosenState = "selected" | "checked";

/** The state of one segment, read where the look is applied. */
export interface SegmentState {
  selected: Live<boolean | undefined>;
  disabled?: Live<boolean | undefined>;
}

/** The props a segment's look gives it. */
export interface SegmentLook {
  /** The segment's paint (its corner, its edge, its resting and chosen ink) as classes. */
  readonly class: string;
  readonly style: ViewStyle;
  readonly hoverStyle: ViewStyle | undefined;
  readonly activeStyle: ViewStyle | undefined;
  readonly focusVisibleStyle: ViewStyle;
  readonly hitSlop?: { top: number; bottom: number };
}

/** Options of `segmentTrack`. */
interface SegmentTrackOptions {
  /** The state its chosen segment is in, which the chosen ink and weight are classes of. */
  chosen: ChosenState;
  size?: Live<SegmentSize | undefined>;
  /** Share the track's width between the segments (always on a touch screen). */
  fill?: Live<boolean | undefined>;
  /** Lay the segments in a column instead of a row. */
  vertical?: Live<boolean | undefined>;
}

/** A segment's label size: 13, 12 on a small track, the theme's label role on `lg`. No type role
 * is sized for the first two (`label` is 14 / 15). */
export function segmentLabelSize(size: SegmentSize | undefined): number {
  return size === "sm" ? 12 : size === "lg" ? font.size("label") : 13;
}

/** A segment's icon side: 14 at `sm` and `md`, the theme's middle icon at `lg`. */
export function segmentIconSize(size: SegmentSize | undefined): number {
  return size === "lg" ? iconSize.md : 14;
}

/**
 * The classes of a segment's label and states: the resting ink and weight, the chosen ones under
 * `chosen:` (so an app's `class`, plain or under that state, restyles the label), the hover of a
 * segment that is not chosen, the press that dims, and the disabled fade.
 */
export function segmentClass(
  chosen: ChosenState,
  state: SegmentState,
  chosenInk: ViewStyle["backgroundColor"],
): string {
  const disabled = read(state.disabled) ?? false;
  return [
    inkClass(colors.mutedForeground),
    inkClass(chosenInk, chosen),
    weightClass(font.weight("label")),
    weightClass(control("tabs").selectedWeight, chosen),
    enabledStateClass(disabled, hover(state), "hover"),
    enabledStateClass(disabled, pressed(), "active"),
    disabledClass(),
  ]
    .filter(Boolean)
    .join(" ");
}

/** What `segmentClass` cannot say of a segment's hover. */
export function segmentHoverStyle(state: SegmentState): ViewStyle | undefined {
  return read(state.disabled) ? undefined : lookClasses(hover(state)).rest;
}

/** What `segmentClass` cannot say of a segment's press. */
export function segmentActiveStyle(state: SegmentState): ViewStyle | undefined {
  return read(state.disabled) ? undefined : lookClasses(pressed()).rest;
}

/**
 * A sunken track with a plate under the chosen segment, and the segment's own box as that plate:
 * the pointer's hover lands exactly where the plate does. The corners are concentric, and the
 * inset and padding continue one symmetric step from `sm` to `lg` (the theme has no larger track
 * step). The track is as wide as its segments with a pointer (`fill` spans the row, as a touch
 * screen always does). The theme's `tabs` slot draws it for both controls, because a strip of tabs
 * and a row of segments are the same control to the theme.
 *
 * The track's and the plate's paint are classes (the app's come after them); the layout and what
 * no class says stay style. Where the plate sits is the control's own.
 */
export function segmentTrack(o: SegmentTrackOptions) {
  const small = () => read(o.size) === "sm";
  const large = () => read(o.size) === "lg";
  const spread = () => !pointer || !!read(o.fill);
  const vertical = () => !!read(o.vertical);
  // The track's padding, and the room the plate keeps inside it.
  const inset = () => (small() ? 2 : large() ? 4 : 3);
  const height = () => (small() ? controlHeight.sm : large() ? controlHeight.lg : controlSize.tabs);
  const pill = () => control("tabs").track.corner === CAPSULE_RADIUS;
  // `full` snaps to half the track's height; the plate's corner is one inset inside it.
  const corners = (step = 0) => rounded(pill() ? height() / 2 : control("tabs").track.corner, step);
  const trackFace = (): ViewStyle => ({ ...corners(), ...control("tabs").track.style });
  // A segment's box: the plate's corner and its (transparent) edge.
  const face = (): ViewStyle => {
    const edge = control("tabs").indicator.style.borderColor;
    return {
      ...corners(inset()),
      borderWidth: edge === undefined || edge === "transparent" ? 0 : stroke.control,
      borderColor: "transparent",
    };
  };
  const plateFace = (): ViewStyle => ({ ...face(), ...control("tabs").indicator.style });
  const padding = () => {
    if (vertical()) return large() ? 12 : 8;
    // The plate is the capsule here, one inset inside the track.
    if (pill())
      return sidePadding(small() ? 10 : large() ? 16 : 12, height() - 2 * inset(), height() / 2);
    if (spread()) return large() ? 10 : 8;
    return large() ? 12 : 10;
  };
  return {
    get class(): string {
      return lookClasses(trackFace()).class;
    },
    get style(): ViewStyle {
      return {
        // A column is as tall as its segments; a row is at least one control high, and grows with
        // its labels.
        ...(vertical() ? {} : { minHeight: height() }),
        flexDirection: vertical() ? "column" : "row",
        // As wide and as tall as its segments, and no `alignSelf`: the row it stands in lines it up.
        ...(spread() ? { alignSelf: "stretch" } : { width: "fit-content", height: "fit-content" }),
        gap: 2,
        padding: inset(),
        ...lookClasses(trackFace()).rest,
      };
    },
    /** The room between the track's edge and the plate. */
    get inset(): number {
      return inset();
    },
    get plateClass(): string {
      return lookClasses(plateFace()).class;
    },
    get plateStyle(): ViewStyle {
      return lookClasses(plateFace()).rest ?? {};
    },
    segment: (state: SegmentState, iconOnly?: boolean): SegmentLook => ({
      get class(): string {
        return [
          lookClasses(face()).class,
          segmentClass(o.chosen, state, control("tabs").indicator.ink),
        ]
          .filter(Boolean)
          .join(" ");
      },
      get style(): ViewStyle {
        return {
          flexDirection: "row",
          alignItems: "center",
          justifyContent: vertical() ? "flex-start" : "center",
          gap: 6,
          // A column's segments keep the control's height and span its width; a row's share its
          // width, or are as wide as their labels.
          ...(vertical()
            ? { alignSelf: "stretch", flexShrink: 0, minHeight: height() }
            : spread()
              ? { flex: 1 }
              : { flexShrink: 0 }),
          // Concentric with a capsule track: a plate is never narrower than it is tall, so a short
          // label ("10", "1") stays a round or horizontal capsule instead of standing on end
          // against the track's semicircle. An icon alone is a square of that height.
          ...(!vertical() && (pill() || iconOnly) ? { minWidth: height() - inset() * 2 } : {}),
          paddingHorizontal: iconOnly && !vertical() ? 0 : padding(),
          ...lookClasses(face()).rest,
        };
      },
      get hoverStyle() {
        return segmentHoverStyle(state);
      },
      get activeStyle() {
        return segmentActiveStyle(state);
      },
      get focusVisibleStyle(): ViewStyle {
        return feedback.focusRing();
      },
      get hitSlop() {
        if (vertical()) return undefined;
        const slop = feedback.touchSlop(height());
        return slop === undefined ? undefined : { top: slop, bottom: slop };
      },
    }),
  };
}

/** Under the pointer, a segment that is neither chosen nor disabled. */
const hover = (state: SegmentState): ViewStyle | undefined =>
  read(state.selected) || read(state.disabled) ? undefined : feedback.hoverStyle();

/** A pressed segment dims. */
const pressed = (): ViewStyle => ({ opacity: feedback.passive.pressedOpacity });
