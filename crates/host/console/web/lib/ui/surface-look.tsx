// How a surface, its material and an inset track are drawn.

import type { JSX, StyleProp, ViewProps, ViewStyle } from "nsh";
import { context, split, untracked, View } from "nsh";
import { titleBar } from "nsh/desktop";

import {
  CAPSULE_RADIUS,
  colors,
  control,
  type ResolvedSurface,
  resolveSurface,
  rounded,
  shape,
  stroke,
  surfaceBorderWidth,
  terminal,
  TERMINAL_COLUMN,
  TERMINAL_GAP,
  TERMINAL_ROW,
} from "./theme";
import { joinClass, lookClasses } from "./look";
import { density } from "./sizes";

/**
 * How far a panel's scrolling body reaches past its content on every side: the scroll view's clip
 * edge sits this far outside the content, so a control at the edge keeps its shadow, its border and
 * its focus ring (a raised stepper button at a sheet's side). The content stays where it was: the
 * body's margin takes the room back and its content's padding gives it again. 0 in the terminal,
 * whose cells draw no shadows.
 */
export const BODY_BLEED = terminal ? 0 : 8;

/**
 * How many points content pinned to a window edge clears the hidden title bar's area: the bar's
 * height on `top` and `bottom` whenever it has one, and on `left` or `right` only when the
 * window's controls sit at that end. All 0 off the desktops, with a system title bar, in full
 * screen or in the terminal.
 */
export function titleBarInset(edge: "top" | "bottom" | "left" | "right"): number {
  const bar = titleBar();
  const height = bar.height > 0 ? bar.height : 0;
  if (height === 0) return 0;
  if (edge === "left") return bar.left > 0 ? height : 0;
  if (edge === "right") return bar.right > 0 ? height : 0;
  return height;
}

/** Options of `cardSurface`. */
interface CardSurfaceOptions {
  /** Padded as a `Card`'s content (`density.pad`: 14 with a pointer, 16 on
   * a touch screen): rows (`listRow`) need it, their hover fill reaching
   * into it. Space other content with a `gap` (`density.gap`). */
  padded?: boolean;
  /** The corner radius (default `shape.container`). */
  corner?: number;
  /** Draw the card's shadow (`resolveSurface({ role: "card" })`); `false` keeps the body
   * alone where a host clips its content (`resolveSurface({ role: "card", elevation: false })`). */
  elevation?: boolean;
}

/**
 * The flat surface a section's content sits on (a card's): the card finish
 * (`resolveSurface({ role: "card" })`: its fill, edge and shadow), one hairline edge and the
 * container corners (`shape.container`). In the terminal a border whose row
 * and column on each side the padding fills out, so the content starts one
 * Cell inside it. Spread it into a view's `style`, then add the layout
 * (`overflow: "hidden"` for content that reaches its edges).
 */
export function cardSurface(o?: CardSurfaceOptions): ViewStyle {
  if (terminal) {
    return {
      borderWidth: stroke.hairline,
      borderColor: colors.border,
      paddingVertical: TERMINAL_ROW - 1,
      paddingHorizontal: 2 * TERMINAL_COLUMN - 1,
    };
  }
  const card = resolveSurface({ role: "card", elevation: o?.elevation !== false }).style;
  return {
    ...card,
    ...rounded(o?.corner ?? shape.container),
    borderWidth: surfaceBorderWidth(card.borderColor as string | undefined),
    ...(o?.padded ? { padding: density.pad } : {}),
  };
}

/** The Tailwind radius steps a bare `rounded-*` names, in points. The theme's `md`, `lg` and
 * `xl` steps read its radius tokens instead, so they are not listed here. */
const RADIUS_STEP: Record<string, number> = {
  none: 0,
  xs: 2,
  sm: 4,
  "2xl": 16,
  "3xl": 24,
};

/** NSH's rem, in points: `rounded-[0.5rem]` is 8. */
const REM_POINTS = 16;

/** The corners a `rounded-*` side prefix names, in corner order (top-left first). */
const RADIUS_SIDES: Record<string, readonly number[]> = {
  t: [0, 1],
  r: [1, 2],
  b: [2, 3],
  l: [0, 3],
  tl: [0],
  tr: [1],
  br: [2],
  bl: [3],
  s: [0, 3],
  e: [1, 2],
  ss: [0],
  se: [1],
  ee: [2],
  es: [3],
};

/** The radius a `rounded-*` value names, or `undefined` for one this library does not read. */
function classRadius(value: string): number | undefined {
  if (value === "full") return CAPSULE_RADIUS;
  if (value === "md" || value === "(--radius)" || value === "(--radius-md)") return shape.control;
  if (value === "lg" || value === "(--radius-lg)") return shape.container;
  if (value === "xl" || value === "(--radius-xl)") return shape.modal;
  if (value.startsWith("[") && value.endsWith("]")) {
    const raw = value.slice(1, -1);
    const rem = raw.endsWith("rem");
    const points = Number(raw.replace(/(?:px|rem)$/, "")) * (rem ? REM_POINTS : 1);
    return raw !== "" && Number.isFinite(points) ? points : undefined;
  }
  return RADIUS_STEP[value];
}

/**
 * The corner radii a frame's Tailwind `class` and `classList` draw. A later class wins and a
 * variant (`hover:rounded-*`) states no resting corner. `style` still wins over these: a frame
 * lays this before its own style.
 */
export function classCornerStyle(
  className?: string | null,
  classList?: Record<string, boolean | null | undefined>,
): ViewStyle | undefined {
  const corners: (number | undefined)[] = [undefined, undefined, undefined, undefined];
  let stated = false;
  const read = (name: string) => {
    if (name.includes(":")) return;
    if (name === "rounded") {
      for (let i = 0; i < corners.length; i++) corners[i] = shape.control;
      stated = true;
      return;
    }
    const match = /^rounded(?:-(tl|tr|br|bl|ss|se|ee|es|t|r|b|l|s|e))?-(.+)$/.exec(name);
    if (!match) return;
    const radius = classRadius(match[2]!);
    if (radius === undefined) return;
    const sides = match[1] ? RADIUS_SIDES[match[1]] : [0, 1, 2, 3];
    if (!sides) return;
    for (const side of sides) corners[side] = radius;
    stated = true;
  };
  for (const name of className?.split(/\s+/) ?? []) if (name) read(name);
  for (const [name, on] of Object.entries(classList ?? {})) if (on) read(name);
  if (!stated) return undefined;
  // physical: the corner classes name the screen's physical corners, not reading sides.
  const style: ViewStyle = {};
  if (corners[0] !== undefined) style.borderTopLeftRadius = corners[0];
  if (corners[1] !== undefined) style.borderTopRightRadius = corners[1];
  if (corners[2] !== undefined) style.borderBottomRightRadius = corners[2];
  if (corners[3] !== undefined) style.borderBottomLeftRadius = corners[3];
  return style;
}

/**
 * Whether the frame being made sits inside a glass frame (`SurfaceFrame`).
 * The value is a reader, so a frame that only learns it is nested reads it when it draws.
 */
const GlassContext = context<() => boolean>(() => false);

/** The look a frame actually draws. Glass is drawn once: a frame inside another glass frame keeps
 * its fill, gradient, edge, corner and shadow, and its glass drops to opaque (`materialMode` with
 * `nested`).
 */
function drawnSurface(look: ResolvedSurface, nested = false): ResolvedSurface {
  if (!nested || look.material === null || look.request === undefined) return look;
  return resolveSurface({ ...look.request, nested: true });
}

/** Props of `SurfaceFrame`: every view prop, plus the surface to paint. */
interface SurfaceFrameProps extends Omit<ViewProps, "children"> {
  /** The resolved surface to paint (`resolveSurface`). */
  readonly look: ResolvedSurface;
  /** The frame's own style; the caller's `class` and `style` go over it. Inside another glass
   * frame its fill and glass give way to the opaque fill. */
  readonly skin: ViewStyle;
  /** Content drawn in the surface. Read once. */
  readonly children?: JSX.Element;
}

/**
 * The one renderer of a resolved surface. The fill, edge, blur, platform material and outer shadow
 * sit on the frame. A frame inside another glass frame draws its opaque fill only (`materialMode`). The
 * outer node and the children's parent stay put when the theme changes.
 */
export function SurfaceFrame(props: SurfaceFrameProps) {
  const [, rest] = split(props, ["look", "skin", "class", "style", "children"]);
  // Whether the frame around this one is glass. Read when the frame draws, not in the body: the
  // parent frame's provider is set only then.
  const parent = GlassContext();
  const look = () => drawnSurface(props.look, parent());
  const ownsGlass = untracked(() => props.look.material !== null);
  const inside = () => ownsGlass || parent();
  const skin = () => {
    if (props.look.material === null || !parent()) return lookClasses(props.skin);
    const drawn = look().materialStyle;
    const own = props.look.materialStyle;
    return lookClasses({
      ...props.skin,
      backgroundColor: drawn.backgroundColor,
      backdropFilter: drawn.backdropFilter,
      glassEffect: drawn.glassEffect,
      // The CSS rung's glass highlight goes with the material; a skin's own gradient or shadow stays.
      ...(props.skin.backgroundImage === own.backgroundImage
        ? { backgroundImage: drawn.backgroundImage }
        : {}),
      ...(props.skin.boxShadow === own.boxShadow ? { boxShadow: drawn.boxShadow } : {}),
    });
  };
  return (
    <GlassContext.Provider value={inside}>
      <View
        ios={look().platformProps.ios}
        macos={look().platformProps.macos}
        windows={look().platformProps.windows}
        android={look().platformProps.android}
        {...rest}
        class={joinClass(skin().class, props.class)}
        style={[skin().rest, props.style ?? null]}
      >
        {props.children}
      </View>
    </GlassContext.Provider>
  );
}

/** A caller's `style` as one object, for the look it decides: an app's own fill replaces a surface's
 * material. The layers themselves go on the view as given. */
export function flattened(style: StyleProp<ViewStyle>): ViewStyle {
  const one: Record<string, unknown> = {};
  const add = (layer: unknown) => {
    if (Array.isArray(layer)) {
      for (const inner of layer) add(inner);
    } else if (layer && typeof layer === "object") {
      Object.assign(one, layer);
    }
  };
  add(style);
  return one as ViewStyle;
}

/** The look a box draws where it stands: inside a glass frame its opaque fill. Call it while the
 * component renders. */
export function surfaceHere(look: () => ResolvedSurface): () => ResolvedSurface {
  const parent = GlassContext();
  return () => drawnSurface(look(), parent());
}

/** Props of `MaterialBacking`. */
interface MaterialBackingProps {
  /** The surface whose material is drawn, or `null` for none: the box around it paints its own. */
  readonly look: ResolvedSurface | null;
  /** The corners, and any side that runs past the box it fills. */
  readonly box: ViewStyle;
  /** The box's content, over the material. */
  readonly children?: JSX.Element;
}

/**
 * A surface's material behind the content of a box `nsh/base` draws, which takes a style but no
 * platform material (a sheet's panel). The box keeps its edge and its shadow and drops its fill;
 * this fills it from inside. `SurfaceFrame` is the one for a view of the library's own.
 */
export function MaterialBacking(props: MaterialBackingProps) {
  const parent = GlassContext();
  const paint = (look: ResolvedSurface): ViewStyle => {
    const { backgroundColor, backdropFilter, glassEffect } = look.materialStyle;
    return { backgroundColor, backdropFilter, glassEffect };
  };
  return (
    <GlassContext.Provider value={() => props.look !== null || parent()}>
      <If when={props.look}>
        {(look) => (
          <View
            ios={look().platformProps.ios}
            macos={look().platformProps.macos}
            windows={look().platformProps.windows}
            style={{
              position: "absolute",
              top: 0,
              bottom: 0,
              start: 0,
              end: 0,
              // Under the grabber, which the box draws before its content.
              zIndex: -1,
              pointerEvents: "none",
              ...props.box,
              ...paint(look()),
            }}
          />
        )}
      </If>
      {props.children}
    </GlassContext.Provider>
  );
}

/** Options of `ProgressiveBlur`. */
export interface ProgressiveBlurOptions {
  /** Which edge stays sharp. Default `top`. */
  readonly edge?: "top" | "bottom";
  /** Backdrop blur radius in points. Default 20. */
  readonly blur?: number;
  /** Where the mask reaches transparent, as a fraction of the bar. Default 0.68. */
  readonly fadeStop?: number;
}

/** The five stacked backdrop-filter layers of `ProgressiveBlur`. */
const PROGRESSIVE_BLUR_LAYERS = 5;
const PROGRESSIVE_BLUR_INDICES = Array.from(
  { length: PROGRESSIVE_BLUR_LAYERS },
  (_, index) => index,
);

/**
 * One layer of the progressive blur: its radius doubles towards the blurred edge, and its mask
 * turns opaque further in, so the blur grows towards that edge by `fadeStop` and clears beyond it.
 * Colors in the gradient are mask coverage, not paint.
 */
function progressiveBlurLayerStyle(index: number, options?: ProgressiveBlurOptions): ViewStyle {
  const edge = options?.edge ?? "top";
  const blur = options?.blur ?? 20;
  const fade = (options?.fadeStop ?? 0.68) * 100;
  const clear = 100 - fade;
  const start = clear + fade * (index / PROGRESSIVE_BLUR_LAYERS);
  const end = clear + fade * ((index + 1) / PROGRESSIVE_BLUR_LAYERS);
  const radius = blur / 2 ** (PROGRESSIVE_BLUR_LAYERS - 1 - index);
  return {
    position: "absolute",
    start: 0,
    end: 0,
    top: 0,
    bottom: 0,
    pointerEvents: "none",
    backdropFilter: `blur(${radius}px)`,
    // color: mask coverage for the blur band, not paint.
    maskImage: `linear-gradient(${edge === "bottom" ? "to bottom" : "to top"}, transparent ${start}%, black ${end}%)`,
  };
}

/** Props of `ProgressiveBlur`. */
export interface ProgressiveBlurProps extends ProgressiveBlurOptions {
  readonly class?: string;
  readonly style?: StyleProp<ViewStyle>;
  /** The band's test id. */
  readonly testID?: string;
}

/**
 * A non-interactive band of five stacked backdrop-filter layers along the top (or bottom) of the
 * nearest positioned ancestor: each layer doubles the blur radius, the strongest equals `blur`,
 * and the masks fade in towards that edge so content under the far side stays sharp. The terminal
 * draws nothing: a blur there has no backdrop to sample. `style` covers the default band (64
 * points, pinned to `start` and `end`).
 */
export function ProgressiveBlur(props: ProgressiveBlurProps) {
  if (terminal) return null;
  const options = (): ProgressiveBlurOptions => ({
    edge: props.edge,
    blur: props.blur,
    fadeStop: props.fadeStop,
  });
  return (
    <View
      class={props.class}
      testID={props.testID}
      style={[
        {
          pointerEvents: "none",
          position: "absolute",
          start: 0,
          end: 0,
          height: 64,
          ...(props.edge === "bottom" ? { bottom: 0 } : { top: 0 }),
        },
        props.style ?? null,
      ]}
    >
      <Each of={PROGRESSIVE_BLUR_INDICES}>
        {(index) => <View style={progressiveBlurLayerStyle(index(), options())} />}
      </Each>
    </View>
  );
}

/** Options of `toolbarTrack`. */
interface ToolbarTrackOptions {
  /** A column of tools (a `Toolbar`'s `axis="vertical"`). */
  vertical?: boolean;
}

/**
 * The inset track a toolbar or a `ToggleGroup` sits in: its tools in a row
 * (a column when `vertical`) 2 points apart, 3 points inside its edge, on
 * the inset with a hairline edge. A terminal sets each tool as its label
 * two columns apart and wraps a row too narrow for them.
 */
export function toolbarTrack(o?: ToolbarTrackOptions): ViewStyle {
  return {
    flexDirection: o?.vertical ? "column" : "row",
    alignItems: o?.vertical && terminal ? "flex-start" : "center",
    gap: terminal ? TERMINAL_GAP : 2,
    flexWrap: terminal && !o?.vertical ? "wrap" : undefined,
    padding: 3,
    ...rounded(control("toolbar").track.corner),
    ...control("toolbar").track.style,
  };
}

/**
 * A dialog that is a page rather than a card in the middle of the window: it fills what the
 * `nsh/base` dialog gives it, over the page's fill, and takes the card's edge, radius, shadow,
 * padding, width and height cap off (it fills the window) — the content is laid out as a page.
 *
 * `DialogContent` wears it by itself for `systemPresentation`, which draws no card at all; the app
 * does not pass it. A dialog of the library's own that owns its whole surface on every platform — a
 * lightbox, a full-screen editor — wears the two halves itself, `boxStyle` and `class`. `fill` is
 * the page's own ground: the window's fill unless the page paints one (`"transparent"` over an
 * image viewer's ground).
 */
export function dialogPage(fill: ViewStyle["backgroundColor"] = colors.background): {
  /** The page's fill, no edge, no corners: the card's classes, over its look's. */
  class: string;
  /** Where the page fills the window: the box's style (`boxStyle`). */
  style: ViewStyle;
} {
  const page = lookClasses({
    borderWidth: 0,
    borderColor: "transparent",
    borderRadius: 0,
    boxShadow: "none",
    ...(terminal ? {} : { backgroundColor: fill }),
  });
  return {
    class: page.class,
    style: {
      flex: 1,
      margin: 0,
      // Over a card's width and height cap.
      width: "100%",
      maxWidth: "100%",
      maxHeight: "100%",
      padding: 0,
      gap: 0,
      ...page.rest,
    },
  };
}
