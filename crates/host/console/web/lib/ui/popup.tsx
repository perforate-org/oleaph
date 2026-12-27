// The surface, motion and scrim shared by menus, popovers and dialogs.

import type { JSX, StyleProp, TextStyle, ViewStyle } from "nsh";
import { computed, horizontalSizeClass, platform, reduceMotion, untracked, View } from "nsh";

import {
  colors,
  control,
  font,
  type MaterialHost,
  metrics,
  motion,
  resolveSurface,
  rounded,
  shape,
  stroke,
  surfaceBorderWidth,
  terminal,
  TERMINAL_COLUMN,
} from "./theme";
import { currentRowInk } from "./feedback";
import { CheckMark } from "./icons";
import { popupContentLook, popupHost } from "./layer";
import { joinClass, lookClasses } from "./look";
import { motionClass, presetFrameStyles } from "./motion";
import { SurfaceFrame } from "./surface-look";
import { pointer } from "./utils";

/** How a menu, list or picker presents itself: `nsh/base`'s `presentation`. */
export type MenuPresentation = "auto" | "popover" | "sheet";

/**
 * Whether a popup is presented at its trigger, as `nsh/base` presents it: on the desktops, and
 * on an iPad while its window is regular in width (UIKit's horizontal size class); a sheet
 * elsewhere. Read it in a getter or a binding: an iPad's window can be resized across it.
 */
export function menuIsPopup(): boolean {
  return (
    pointer ||
    (platform.os === "ios" &&
      platform.idiom === "pad" &&
      !platform.catalyst &&
      horizontalSizeClass() === "regular")
  );
}

/** Whether a popup with this `presentation` is a popup at its trigger: an explicit choice wins,
 * `"auto"` asks `menuIsPopup`. */
export function menuPresentsPopup(presentation?: MenuPresentation): boolean {
  return presentation === "popover" || (presentation !== "sheet" && menuIsPopup());
}

/** A look drawn as classes and the style that is left: what `lookClasses` returns for a text. */
interface DialogTextLook {
  /** The ink, as a class. */
  class: string;
  /** The type and the layout. */
  rest: TextStyle | undefined;
}

/** A card dialog's title: NSH Gallery's 17 points with a pointer, 20 on a touch screen, in the title role. */
export function dialogTitle(): DialogTextLook {
  return lookClasses({
    // density: NSH Gallery's card title, 17 with a pointer and 20 on touch; no type role has either.
    fontSize: platform.desktop ? 17 : 20,
    fontWeight: font.weight("title"),
    color: colors.foreground,
  });
}

/** A card dialog's text under its title: the body role in the muted colour. */
export function dialogText(): DialogTextLook {
  return lookClasses({
    fontSize: font.size("body"),
    lineHeight: font.lineHeight("body"),
    color: colors.mutedForeground,
  });
}

/**
 * The scrim behind what is modal (a sheet, a dialog, a menu's sheet on a
 * touch screen): the theme's `scrim`, one dimming for every overlay. Pass
 * it as the overlay's `backdropStyle`.
 */
export function backdrop(): ViewStyle {
  return { backgroundColor: colors.scrim };
}

/** The side of its trigger a popup is on. */
export type PopupSide = "top" | "bottom" | "left" | "right";

/** How a popup lines up with its trigger along that side. */
export type PopupAlign = "start" | "center" | "end";

/**
 * Where a popup sits, in Radix's and shadcn's names: `side`, `align`, `sideOffset` and
 * `collisionPadding`. `nsh/base` takes a `placement` side, an `align` and two distances, so these
 * four map onto those without changing where a popup lands.
 */
export interface PopupPositioning {
  /** The edge of the trigger that faces it (default `bottom`). */
  side?: PopupSide;
  /** How it lines up with the trigger along that edge (default `start`). */
  align?: PopupAlign;
  /** The gap between the trigger and the popup. */
  sideOffset?: number;
  /** The distance it keeps from the edges of the safe area. */
  collisionPadding?: number;
}

/** How far a popup slides out of its trigger's edge as it comes in when the theme preset specifies no offset. */
const ENTER_DISTANCE = 4;

/** How far a popup slides in: the preset's offset, else `ENTER_DISTANCE`. */
const popInDistance = (fromY: number, distance?: number): number =>
  distance ?? (fromY !== 0 ? Math.abs(fromY) : ENTER_DISTANCE);

/** The dot of a choice in a menu, and the corners that make it round: 6 points across. */
const DOT = 6;

/** Options of `popupSurface`. */
interface PopupSurfaceOptions {
  /**
   * Draw the overlay's elevation: its shadow and Android elevation. Default `true`; `false` for a
   * palette laid inline on a page, whose shadow belongs to the container that floats it.
   */
  readonly elevation?: boolean;
  /** The named part of the popover layer; defaults to `"menu"`. */
  readonly part?: "menu" | "popover";
  /** Which material host the popup is drawn in; a base popup box defaults to `"popup"`. */
  readonly host?: MaterialHost;
}

/**
 * The surface every anchored popup shares (menus, popovers, a select's
 * list): the floating tier, one edge, a soft shadow, the theme's `popup.corner`
 * (its `radius` unless it says otherwise) and 4 points around its rows (Design
 * Guides, "Surfaces and elevation"). A terminal shows it by its line alone: a
 * box there is its line or its fill. `{ elevation: false }` leaves the shadow
 * and Android elevation to the container that floats it.
 *
 * Style only: callers that float a host reading `popupHost(resolveSurface(...))` pass
 * its style and spread its platform props separately; inline hosts take this style.
 */
export function popupSurface(o?: PopupSurfaceOptions): ViewStyle {
  const overlay = popupHost(
    resolveSurface({
      layer: "popover",
      host: o?.host ?? "popup",
      ...(o?.part === undefined ? {} : { part: o.part }),
      ...(o?.elevation === false ? { elevation: false } : {}),
    }),
  ).style;
  // A terminal draws a popup as its line alone, over no fill of its own.
  if (terminal) {
    return {
      ...rounded(control("popup").corner),
      borderWidth: stroke.hairline,
      padding: POPUP_PAD,
      borderColor: overlay.borderColor as string | undefined,
    };
  }
  return {
    ...rounded(control("popup").corner),
    borderWidth: surfaceBorderWidth(overlay.borderColor as string | undefined),
    padding: POPUP_PAD,
    ...overlay,
  };
}

/** Options of `popoverSurface`. */
interface PopoverSurfaceOptions {
  /** Its width; unset, as wide as its content. */
  width?: number;
  /** A small note (a line or two): 12 points of padding, its rows 4 apart. */
  compact?: boolean;
  /** Which material host the popup is drawn in; defaults to `"popup"`. */
  host?: MaterialHost;
}

/**
 * A popover's surface (`PopoverContent`'s and `HoverCardContent`'s panel, and a color picker's):
 * the popup surface every menu shares (`popupSurface`: the popover layer's fill, edge and soft
 * shadow, 10-point corners), 14 points of padding with a pointer and 16 on a touch screen, its
 * rows 12 apart; `compact` narrows it to 12 and 4.
 */
export function popoverSurface(o?: PopoverSurfaceOptions): ViewStyle {
  const room: ViewStyle = terminal
    ? // The terminal's padding and gap are one character column (`metrics.control`).
      { padding: TERMINAL_COLUMN, gap: TERMINAL_COLUMN }
    : o?.compact
      ? { padding: 12, gap: 4 }
      : // density: a popover's 14-point padding with a pointer, 16 on touch, over NSH Gallery's 12-point rows.
        { padding: platform.desktop ? 14 : 16, gap: 12 };
  return { ...popupSurface({ part: "popover", host: o?.host }), ...room, width: o?.width };
}

/**
 * The spacing of a list's rows in a popup or a palette, from the theme in use
 * (`dimension.size.item`): `inset` from the container's edge to a row's fill,
 * `pad` from the fill's edge to its text, `bleed` above the first row and below
 * the last (a theme whose rows span the frame keeps 8 there so they clear its
 * corners). A terminal's rows span the frame, their text one Cell in. A trigger
 * whose chosen row lies over it (a select's) sets its text `inset + pad` in, so
 * title lies on title.
 */
export const itemSpacing = {
  get inset(): number {
    return terminal ? 0 : metrics.item.inset;
  },
  get pad(): number {
    return terminal ? TERMINAL_COLUMN : metrics.item.pad;
  },
  get bleed(): number {
    return terminal ? 0 : metrics.item.bleed;
  },
};

/** The least room a popup keeps around its rows: 4 points, which is also the least room a row
 * keeps above and below its own content (`rowVerticalPad`). */
const POPUP_PAD = 4;

/**
 * The room above and below a row's content, so a row can hold a line under its title
 * (`detail`) without touching the row after it: the theme's `inset` between rows — the same
 * room the list keeps at its edges — and `POPUP_PAD` for a theme that draws its rows
 * full-bleed (Material). A one-line row does not grow by it: the row's least height is the
 * taller of the two.
 */
export function rowVerticalPad(): number {
  return Math.max(itemSpacing.inset, POPUP_PAD);
}

/** A list's container padding around its rows: `inset` at the sides, `bleed` above and below,
 * which a theme whose rows span the frame keeps at 8. */
export function listPadding(): ViewStyle {
  return {
    paddingHorizontal: itemSpacing.inset,
    paddingVertical: itemSpacing.bleed,
  };
}

/** The grabber's width: one 36×5 pill in every theme, the platforms' common size (M3's drag
 * handle is 32×4; theme contract v2 keeps one grabber rather than a per-theme table). */
const SHEET_GRABBER_WIDTH = 36;
/** The grabber pill's height in points: one 5-point pill in every theme. */
const SHEET_GRABBER_HEIGHT = 5;

/** A bottom sheet's grabber: a pill centered at its top edge in the theme's border color. */
export function sheetGrabber(): ViewStyle {
  return {
    width: SHEET_GRABBER_WIDTH,
    height: SHEET_GRABBER_HEIGHT,
    borderRadius: Math.ceil(SHEET_GRABBER_HEIGHT / 2),
    alignSelf: "center",
    backgroundColor: colors.border,
  };
}

/** The band above a bottom sheet's content: top padding at least the modal corner radius
 * (`shape.modal`) so nothing enters the rounded corners, and the gap under the grabber before
 * the first row. */
export function sheetTopBand(): { paddingTop: number; gap: number } {
  const corner = shape.modal;
  return { paddingTop: Math.max(Number.isFinite(corner) ? corner : 0, 8), gap: 14 };
}

/** A list row's corners: concentric with its container's (the container's radius less `inset`,
 * at least 2), square when the container is or the row is full-bleed. */
export function itemRadius(): number {
  const { inset } = itemSpacing;
  const corner = control("popup").corner;
  return inset === 0 || corner === 0 ? 0 : Math.max(2, corner - inset);
}

/**
 * Where a popup grows from: the edge that faces its trigger. The keys are `PopupSide`s (the
 * measured side of the trigger on screen), so the sides stay physical.
 *
 * physical: the side is measured from the screen, not the reading direction.
 */
const origins: Record<PopupSide, string> = {
  bottom: "top",
  top: "bottom",
  left: "right",
  right: "left",
};

/**
 * A popup's enter and leave on its own box, which `nsh/base` makes on each opening: `style` runs
 * the active theme's `popoverEnter` transition and edge origin, `starting` is the entrance's first
 * frame (from `motion.enterSpec`), and `ending` is the exit's look with the exit timing (from
 * `motion.exitSpec`: one role faster, accelerating curve, no spring). Because they are CSS
 * transitions over the theme's presets, closing mid-entrance reverses from where the box is.
 * Reduced motion, and a terminal, land it at once.
 */
export function popInStyles(
  side: PopupSide = "bottom",
  distance?: number,
): { style: ViewStyle; starting?: ViewStyle; ending?: ViewStyle } {
  if (terminal || reduceMotion()) return { style: {} };
  const preset = motion.preset("popoverEnter");
  const resolved = popInDistance(preset.fromY, distance);
  const frames = presetFrameStyles("popoverEnter", {
    side,
    distance: resolved,
    fromScale: preset.fromScale,
  });
  return { ...frames, style: { transformOrigin: origins[side], ...frames.style } };
}

/**
 * A popup's surface for a `Popover`, `HoverCard` and color picker: the look is `class` and `style`
 * on the overlay surface. Its enter and leave are `popInStyles` on the base popup's own box, so
 * the panel and its shadow move together.
 */
export function PopIn(props: {
  class?: string;
  /** Tailwind classes toggled on the surface. */
  classList?: Record<string, boolean | null | undefined>;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  children: JSX.Element;
}) {
  // The frame follows the popup host's overlay surface across theme switches.
  return (
    <SurfaceFrame
      look={popupContentLook(resolveSurface({ layer: "popover", host: "popup", part: "popover" }))}
      skin={popupSurface({ part: "popover" })}
      testID={props.testID}
      class={props.class}
      classList={props.classList}
      style={props.style}
    >
      {props.children}
    </SurfaceFrame>
  );
}

/**
 * What `read` gives, kept as it was while the popup closes: an app may clear what its content reads as
 * it closes the popup (`<Sheet open={user() !== null}>` around `{card(user()!)}`), which the popup
 * still shows on its way out. It is read again if the popup opens before it is gone.
 */
export function keptWhileClosing(open: () => boolean, read: () => JSX.Element): () => JSX.Element {
  let last: JSX.Element;
  return computed(() => {
    // Open, only what `read` reads runs this again; kept while closing, it follows `open` too.
    if (untracked(open) || open()) last = read();
    return last;
  });
}

/**
 * A popup's `children`, each expression among them kept as it was while the popup closes
 * (`keptWhileClosing`). `nsh/base` does this for its own only child, which here is the popup's frame.
 */
export function PopupChildren(props: { open: boolean; children?: JSX.Element }) {
  const open = () => props.open;
  // Beside another child, an expression is a function of its own.
  const keep = (child: JSX.Element): JSX.Element =>
    typeof child === "function" ? keptWhileClosing(open, child) : child;
  const kids = keptWhileClosing(open, () => {
    // children-lint: read again only as what the children read changes, and not while closing.
    const made = props.children;
    return Array.isArray(made) ? made.map(keep) : keep(made);
  });
  return <>{kids()}</>;
}

/** The indicator part a `MenuMark` goes in: a `group` whose `group-checked:` classes the mark's
 * follow (give the item `indicatorClass={menuIndicator}`). */
export const menuIndicator = "group";

/**
 * A mark's classes: it fades and grows in from 75 % as the item around it is checked and goes the
 * same way, over the theme's `motion.instant` (at once with reduced motion); its `group-checked:`
 * classes follow the indicator part around it (`menuIndicator`).
 */
function menuMarkClass(): string {
  return `scale-75 items-center justify-center opacity-0 ${motionClass(["opacity", "transform"])} group-checked:scale-100 group-checked:opacity-100`;
}

/**
 * The mark of a checkable menu item, its `indicator`: a check (a setting)
 * or a dot (one choice of a group) in a box before the label, so the labels
 * of a menu stay in line. It shows the value through the indicator part
 * around it, which takes the item's state: give the item
 * `indicatorClass={menuIndicator}` (`group`), and the mark's `group-checked:`
 * classes follow the item. It fades and grows in from 75 % in
 * 150 ms as the item is checked and goes the same way, so moving a group's
 * choice crosses over from one item to the next. Reduced motion shows it at
 * once.
 */
export function MenuMark(props: { kind?: "check" | "dot"; tint: string; size?: number }) {
  const size = () => props.size ?? 16;
  return (
    <View class={menuMarkClass()} style={{ width: size(), height: size() }}>
      {props.kind === "dot" ? (
        <View
          class={joinClass(
            lookClasses({ backgroundColor: props.tint }).class,
            currentRowInk("backgroundColor"),
          )}
          style={{ width: DOT, height: DOT, borderRadius: DOT / 2 }}
        />
      ) : (
        <CheckMark
          size={size() - 2}
          weight={2.7}
          tint={props.tint}
          class={currentRowInk("tintColor")}
        />
      )}
    </View>
  );
}
