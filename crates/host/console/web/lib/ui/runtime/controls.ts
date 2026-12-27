/**
 * The 17 control recipes, resolved from the active spec by a typed resolver per slot.
 */
import { platform, type ViewStyle } from "nsh";

import type {
  ChoiceCheckedSpec,
  ColorExpr,
  ControlsSpec,
  ModeOrFlat,
  ShadeExpr,
  SlotSize,
  TrackSpec,
} from "../spec";
import { colors, pairedInk, resolveColor, resolveTokenAliases, tints } from "./colors";
import { buttonCorner, resolveCorner, shape, snapStroke, stroke } from "./metrics";
import { activeSpec, cache, readMode, readTiered, terminal } from "./state";
import {
  compileSurfaceLayer,
  controlFace,
  faceColor,
  mergeSurfaceSpec,
  optionalEdgeShadow,
  type PlatformMaterialProps,
  type ResolvedFace,
  type ResolvedSurface,
  resolveFaceExpr,
  resolveFill,
  resolveShadow,
  resolveSurface,
} from "./surfaces";

/** The shadow a shade expression draws: a structural surface's, a control face's, or none. */
function shadeShadow(shade: ShadeExpr): ViewStyle["boxShadow"] {
  if (shade === "none") return undefined;
  if (typeof shade !== "string") return controlFace(shade.face).style.boxShadow;
  if (shade === "card" || shade === "inset") return resolveSurface({ role: shade }).style.boxShadow;
  const layer =
    shade === "chrome"
      ? "chrome"
      : shade === "dock"
        ? "dock"
        : shade === "modal"
          ? "modal"
          : shade === "overlay"
            ? "toast"
            : "tooltip";
  return resolveSurface({ layer, host: "view" }).style.boxShadow;
}

/** A track as a component draws it: its parts, and the style that paints them. */
interface ResolvedTrack {
  /** The fill; `null`, none. */
  readonly face: string | null;
  /** The edge's colour; `null`, none. */
  readonly edge: string | null;
  readonly corner: number;
  /**
   * The fill, the edge and the shade, each only when the theme draws it: a part a theme writes
   * `"none"` sets no style, so a component spreads this and adds only its own geometry.
   */
  readonly style: ViewStyle;
}

/** One reading for every track (`tabs.track`, `toolbar.track`). */
function resolveTrack(t: TrackSpec): ResolvedTrack {
  const face = faceColor(t.face);
  const edge = t.edge.color === "none" ? null : resolveColor(t.edge.color);
  const width = snapStroke(readTiered(t.edge.width));
  const shadow = shadeShadow(t.shade);
  return {
    face,
    edge,
    corner: resolveCorner(t.corner),
    style: {
      ...(face === null ? {} : { backgroundColor: face }),
      ...(edge === null ? { borderWidth: 0 } : { borderWidth: width, borderColor: edge }),
      ...(shadow === undefined ? {} : { boxShadow: shadow }),
    },
  };
}

function resolveBoxSize(
  raw: SlotSize | { readonly pointer: SlotSize; readonly touch: SlotSize },
  fallback?: readonly [number, number],
): readonly [number, number] {
  const val = readTiered(raw);
  if (val === "same") {
    if (!fallback) throw new Error("`same` size requires a resting thumb size");
    return fallback;
  }
  return typeof val === "number" ? [val, val] : val;
}

/**
 * A color expression as a Tailwind arbitrary color, so the class itself names the active
 * palette's color. The resolver already applies the theme's tint alpha and aliases, and its
 * result is read from the token table, so switching the palette re-tints every row that wears it.
 * Underscores stand in for the spaces an arbitrary class cannot hold.
 */
function paintClass(
  color: ModeOrFlat<ColorExpr>,
  variant: "bg" | "border",
  state?: "focus" | "hover" | "selected" | "selected:hover",
): string {
  const resolved = resolveColor(color) ?? colors.primaryLine;
  return `${state ? `${state}:` : ""}${variant}-[color:${resolved.replaceAll(/\s+/g, "_")}]`;
}

/**
 * A resolved stroke color as a Tailwind arbitrary border class: every resolved value is a color
 * the class can name, a palette token's value and an `oklch()` literal alike. `null` draws
 * `transparent`. Underscores stand in for the spaces an arbitrary class cannot hold.
 */
function edgeClass(color: string | null, side: "all" | "bottom"): string {
  if (color === null) return side === "bottom" ? "border-b-transparent" : "border-transparent";
  const utility = side === "bottom" ? "border-b" : "border";
  return `${utility}-[color:${color.replaceAll(/\s+/g, "_")}]`;
}

/** Resolved edge width and stroke color; `color: null` draws no edge. */
export interface ResolvedEdge {
  readonly width: number;
  readonly color: string | null;
}

/** The choice's edge in both states: the disabled box states its own or draws none. */
export interface ResolvedChoiceEdge extends ResolvedEdge {
  readonly disabledColor: string | null;
}

/** The switch's edge: one color, a width per state. */
export interface ResolvedSwitchEdge {
  readonly off: number;
  readonly on: number;
  readonly color: string | null;
}

/**
 * Strongly typed reactive reader for every control group in `controls` (`docs/theme.md`).
 */
export function control<K extends keyof ResolvedControlMap>(name: K): ResolvedControlMap[K] {
  const m = cache();
  const cached = m.controls[name];
  if (cached !== undefined) return cached;
  const out = RESOLVERS[name](activeSpec().controls);
  m.controls[name] = out;
  return out;
}

type ResolverMap = {
  readonly [K in keyof ResolvedControlMap]: (controls: ControlsSpec) => ResolvedControlMap[K];
};

const RESOLVERS: ResolverMap = {
  button(c) {
    const b = c.button;
    const shadeStyle = shadeShadow(b.shade) ?? "none";
    const secondaryFace = resolveFaceExpr(readMode(b.secondary.face));
    const secondaryFill = secondaryFace?.color ?? colors.secondary;
    const secondaryRaised = secondaryFace?.kind === "surface";
    const outlineEdge = resolveColor(readMode(b.outline.edge)) ?? colors.border;
    const pressFace = resolveFaceExpr(readMode(b.pressed.face));
    const tintFace = resolveFaceExpr(readMode(b.tinted.face));
    const tintEdge = resolveColor(readMode(b.tinted.edge)) ?? colors.primaryLine;
    const desEdge = b.destructive.edge === "none" ? null : resolveColor(b.destructive.edge);
    return {
      corner: buttonCorner,
      shadow: shadeStyle,
      pressed: {
        style: {
          borderColor: "transparent",
          boxShadow: "none",
          ...pressFace?.style,
        } satisfies ViewStyle,
        ink: resolveColor(b.pressed.ink) ?? colors.primaryForeground,
        face: pressFace,
      },
      tinted: {
        style: {
          ...tintFace?.style,
          borderColor: tintEdge,
        } satisfies ViewStyle,
        face: tintFace,
        edge: tintEdge,
      },
      secondary: {
        style: secondaryRaised
          ? secondaryFace.style
          : ({
              backgroundColor: secondaryFill,
              borderColor: "transparent",
              boxShadow: "none",
            } satisfies ViewStyle),
        raised: secondaryRaised,
        hover: resolveColor(readMode(b.secondary.hover)),
        press: resolveColor(readMode(b.secondary.press)),
        /** A raised face's own ink, the pair the theme names for a `secondary` fill, or the text's. */
        ink:
          (secondaryRaised ? secondaryFace.ink : pairedInk(secondaryFill, "secondary")) ??
          colors.foreground,
      },
      outline: {
        style: {
          backgroundColor: resolveColor(readMode(b.outline.face)) ?? "transparent",
          borderColor: outlineEdge,
          boxShadow: shadeShadow(b.outline.shade) ?? "none",
        } satisfies ViewStyle,
        edge: outlineEdge,
        hover: resolveColor(readMode(b.outline.hover)),
        press: resolveColor(readMode(b.outline.press)),
        pressShadow:
          b.outline.pressShade === undefined ? null : (shadeShadow(b.outline.pressShade) ?? "none"),
      },
      destructive: {
        edge: desEdge,
        style: {
          backgroundColor: tints.destructive,
          borderColor: desEdge ?? "transparent",
          ...(b.shade === "none" ? {} : { boxShadow: shadeStyle }),
        } satisfies ViewStyle,
        ink: colors.destructive,
      },
    };
  },
  badge(c) {
    const f = c.badge.field;
    return {
      corner: resolveCorner(c.badge.corner),
      field: {
        corner: resolveCorner(f.corner),
        face: resolveColor(f.face),
        edge: resolveColor(f.edge),
      },
    };
  },
  field(c) {
    const f = c.field;
    const edges = f.edge.sides ? ("all" as const) : ("bottom" as const);
    // `"none"` resolves to `null`: a field with no edge at all has no width, and a side without one
    // beside a drawn edge keeps its room, clear.
    const side = f.edge.sides ? resolveColor(f.edge.color) : null;
    const bottom = resolveColor(f.edge.bottom);
    const sideColor = f.edge.sides ? (side ?? "transparent") : null;
    const bottomColor = bottom ?? "transparent";
    return {
      trigger: f.trigger,
      edges,
      width: side === null && bottom === null ? 0 : stroke.control,
      radius: shape.control,
      // Structural rule: underline fields always have flat bottom corners (0).
      bottomRadius: edges === "bottom" ? 0 : shape.control,
      sideColor,
      sideClass: edgeClass(sideColor, "all"),
      bottomColor,
      bottomClass: edgeClass(bottomColor, "bottom"),
      face: resolveColor(f.face) ?? colors.card,
      softFace: resolveColor(f.soft.face) ?? colors.card,
      softHoverFace: resolveColor(f.soft.hover),
      hoverFace: resolveColor(f.hover.face),
      hoverEdge: resolveColor(f.hover.edge),
      focusFace: resolveColor(f.focus.face),
      shadow: shadeShadow(f.shade) ?? "none",
      focusLine: f.focus.line,
      focusWidth: f.focus.width,
      focusColor: f.focus.color,
      focusShape: f.focus.shape,
    };
  },
  choice(c) {
    const ch = c.choice;
    const size = readTiered(ch.size);
    const box = readTiered(ch.box);
    const corner = resolveCorner(readTiered(ch.corner));
    const edgeColor = resolveColor(ch.edge.color);
    // An edge the theme leaves out is the enabled one; `"none"` is a disabled box with no edge.
    const disabledColor =
      ch.edge.disabled === undefined ? edgeColor : resolveColor(ch.edge.disabled);
    // The chosen face with the edge the slot states over the face's own.
    const checkedStyle = (spec: ChoiceCheckedSpec): ViewStyle | null => {
      const face = resolveFaceExpr(readMode(spec.face));
      if (face === null) return null;
      const edge = resolveColor(spec.edge);
      return edge === null ? face.style : { ...face.style, borderColor: edge };
    };
    return {
      size,
      box,
      corner,
      cell: resolveCorner(ch.cell),
      face: faceColor(ch.face),
      shadow: shadeShadow(ch.shade) ?? "none",
      edge: {
        width: edgeColor === null ? 0 : snapStroke(readTiered(ch.edge.width)),
        color: edgeColor,
        disabledColor,
      },
      checkedStyle: checkedStyle(ch.checked),
      checkedInk: resolveColor(ch.checked.ink) ?? controlFace("primary").ink,
      radioStyle: checkedStyle(ch.radio.checked),
      radioInk: resolveColor(ch.radio.checked.ink),
    };
  },
  dot(c) {
    const dot = c.dot;
    const edgeColor = dot.edge === undefined ? null : resolveColor(dot.edge.color);
    const inset = readTiered(dot.inset);
    const hover = readTiered(dot.hover ?? dot.inset);
    const pressed = readTiered(dot.pressed ?? dot.inset);
    return {
      inset,
      hover,
      pressed,
      // The dot a host of this container draws: the container less twice each ring, floored at 0.
      dot(container: number) {
        const size = (ring: number) => Math.max(0, container - 2 * ring);
        return { size: size(inset), hover: size(hover), pressed: size(pressed) };
      },
      edge:
        dot.edge === undefined || edgeColor === null
          ? null
          : { width: snapStroke(readTiered(dot.edge.width)), color: edgeColor },
      color: dot.color === undefined ? null : resolveColor(dot.color),
    };
  },
  switch(c) {
    const sw = c.switch;
    const size = readTiered(sw.size);
    const smallSize = readTiered(sw.small.size);
    const smallThumb = resolveBoxSize(sw.small.thumb);
    const thumb = resolveBoxSize(sw.thumb.size);
    const thumbOn = resolveBoxSize(sw.thumb.on, thumb);
    const thumbPress = resolveBoxSize(sw.thumb.press, thumb);
    const thumbHover = resolveBoxSize(sw.thumb.hover ?? "same", thumb);
    const shadow = resolveShadow(sw.thumb.shadow);
    const checkedFace = sw.thumb.checked?.face;
    const thumbFace = (checked: boolean) =>
      resolveFaceExpr(readMode(checked && checkedFace !== undefined ? checkedFace : sw.thumb.face));
    const buildThumbStyle = (checked: boolean): ViewStyle => {
      const face = thumbFace(checked);
      const bg = face?.color ?? null;
      const checkedEdge = sw.thumb.checked?.edge;
      const border = resolveColor(
        checked && checkedEdge !== undefined ? checkedEdge : sw.thumb.edge,
      );
      const checkedGrad = sw.thumb.checked?.gradient;
      const grad = checked && checkedGrad !== undefined ? checkedGrad : sw.thumb.gradient;
      const resolvedGrad = readMode(grad ?? null);
      return {
        ...(bg !== null ? { backgroundColor: bg } : {}),
        ...(border !== null ? { borderColor: border } : {}),
        backgroundImage: resolvedGrad ? resolveTokenAliases(resolvedGrad) : "none",
        ...(shadow !== undefined ? { boxShadow: shadow } : {}),
      };
    };
    const offFace = thumbFace(false);
    const onFace = thumbFace(true);
    const offStyle = buildThumbStyle(false);
    const onStyle = buildThumbStyle(true);
    return {
      width: size[0],
      height: size[1],
      smallWidth: smallSize[0],
      smallHeight: smallSize[1],
      corner: resolveCorner(sw.corner),
      thumbCorner: resolveCorner(sw.thumb.corner),
      trackOffFace: faceColor(sw.trackOffFace) ?? colors.muted,
      trackOffShadow: shadeShadow(sw.trackOffShade) ?? "none",
      edge: {
        off: snapStroke(readTiered(sw.edge.off)),
        on: snapStroke(readTiered(sw.edge.on)),
        color: sw.edge.color === "none" ? null : resolveColor(sw.edge.color),
      },
      thumbWidth: thumb[0],
      thumbHeight: thumb[1],
      thumbSmallWidth: smallThumb[0],
      thumbSmallHeight: smallThumb[1],
      thumbOnWidth: thumbOn[0],
      thumbOnHeight: thumbOn[1],
      thumbPressWidth: thumbPress[0],
      thumbPressHeight: thumbPress[1],
      thumbHoverWidth: thumbHover[0],
      thumbHoverHeight: thumbHover[1],
      thumbPressOpacity: sw.thumb.pressOpacity ?? 1,
      thumbStyle: (checked: boolean): ViewStyle => (checked ? onStyle : offStyle),
      thumbFace: (checked: boolean): ResolvedFace | null => (checked ? onFace : offFace),
    };
  },
  track(c) {
    const r = c.track;
    const grooveColor = faceColor(r.face) ?? colors.muted;
    const trackShade = shadeShadow(r.shade) ?? "none";
    const edgeColor = r.edge.color === "none" ? null : resolveColor(r.edge.color);
    return {
      face: grooveColor,
      shadow: optionalEdgeShadow(
        edgeColor ?? undefined,
        typeof trackShade === "string" ? trackShade : undefined,
        readTiered(r.edge.width),
      ),
      hasShade: r.shade !== "none",
      corner: resolveCorner(r.corner),
    };
  },
  fill(c) {
    return resolveFill(c.fill);
  },
  slider(c) {
    const sl = c.slider;
    const thumb = resolveBoxSize(sl.thumb.size);
    const dragging = resolveBoxSize(sl.thumb.dragging, thumb);
    const grad = readMode(sl.thumb.gradient ?? null);
    const edge = resolveColor(sl.thumb.edge);
    const shadow = resolveShadow(sl.thumb.shadow);
    const face = resolveFaceExpr(readMode(sl.thumb.face));
    const draggingFace =
      sl.thumb.draggingFace === undefined ? null : resolveFaceExpr(readMode(sl.thumb.draggingFace));
    return {
      height: readTiered(sl.height),
      band: readTiered(sl.band),
      range: resolveColor(sl.range),
      thumbCorner: resolveCorner(sl.thumb.corner),
      thumbWidth: thumb[0],
      thumbHeight: thumb[1],
      thumbDraggingWidth: dragging[0],
      thumbDraggingHeight: dragging[1],
      thumbDraggingOpacity: sl.thumb.draggingOpacity ?? 1,
      thumbStyle: {
        backgroundColor: face?.color ?? colors.card,
        ...(grad ? { backgroundImage: resolveTokenAliases(grad) } : {}),
        borderColor: edge ?? "transparent",
        ...(shadow !== undefined ? { boxShadow: shadow } : {}),
      } satisfies ViewStyle,
      thumbFace: face,
      thumbDraggingFace: draggingFace?.color ?? null,
      hasThumbEdge: edge !== null && edge !== "transparent",
      thumbEdgeColor: edge,
      thumbShadow: shadow,
    };
  },
  progress(c) {
    return {
      height: c.progress.height,
      thinHeight: c.progress.thinHeight,
      sweep: c.progress.sweep,
    };
  },
  scrollbar(c) {
    return { thickness: readTiered(c.scrollbar.thickness) };
  },
  spinner(c) {
    return { trackOpacity: c.spinner.trackOpacity, shape: c.spinner.shape };
  },
  popup(c) {
    return { corner: resolveCorner(c.popup.corner) };
  },
  list(c) {
    const highlight = c.list.item.highlight;
    const selected = c.list.item.selected;
    const bgCls = paintClass(highlight, "bg", "focus");
    const hover = resolveColor(c.list.item.hover) ?? "transparent";
    const selectedColor = resolveColor(selected) ?? "transparent";
    const selectedHoverColor = resolveColor(c.list.item.selectedHover) ?? selectedColor;
    const rowHeight = readTiered(c.list.item.rowHeight);
    const systemSelected =
      c.list.item.selectedMaterial === "system" && platform.os === "macos" && !terminal;
    const selectedClass = `${paintClass(selected, "bg", "selected")} ${paintClass(c.list.item.selectedHover, "bg", "selected:hover")}`;
    const optionHighlight = c.list.option.highlight;
    const optionSolidInk = pairedInk(resolveColor(optionHighlight), "primary");
    const optionInk = c.list.option.ink;
    const optionContentInk =
      (optionInk === undefined ? null : resolveColor(readMode(optionInk))) ??
      optionSolidInk ??
      null;
    const optionBgCls = paintClass(optionHighlight, "bg", "focus");
    return {
      highlightClass: bgCls,
      // `selected:` ranks below `hover:` in the variant order, so the chosen fill is restated under
      // the pointer: a chosen row takes `selectedHover`, a step above its resting selected fill.
      selectedClass,
      selectedFillClass: paintClass(selected, "bg"),
      selectedRow: systemSelected
        ? {
            class: "",
            platformProps: {
              macos: { backdrop: { material: "selection", blending: "withinWindow" } },
            },
          }
        : { class: selectedClass, platformProps: {} },
      fillClass: paintClass(highlight, "bg"),
      hoverClass: paintClass(c.list.item.hover, "bg", "hover"),
      hover,
      selected: selectedColor,
      selectedHover: selectedHoverColor,
      highlightInk: pairedInk(resolveColor(highlight), "accent") ?? colors.foreground,
      selectedInk: pairedInk(resolveColor(selected), "accent") ?? colors.foreground,
      selectedMark: c.list.item.selectedMark,
      selectedWeight:
        c.list.item.selectedWeight === undefined ? null : readTiered(c.list.item.selectedWeight),
      rowHeight,
      option: {
        highlightClass: optionBgCls,
        fillClass: paintClass(optionHighlight, "bg"),
        highlight: resolveColor(optionHighlight) ?? "transparent",
        selectedClass: paintClass(c.list.option.selected, "bg", "selected"),
        highlightInk:
          optionContentInk ??
          pairedInk(resolveColor(optionHighlight), "accent") ??
          colors.foreground,
        contentInk: optionContentInk,
      },
    };
  },
  tabs(c) {
    return {
      track: resolveTrack(c.tabs.track),
      indicator: compileSurfaceLayer(mergeSurfaceSpec(c.tabs.indicator)),
      selectedWeight:
        c.tabs.selectedWeight === undefined ? null : readTiered(c.tabs.selectedWeight),
    };
  },
  toolbar(c) {
    return { track: resolveTrack(c.toolbar.track) };
  },
  well(c) {
    return { edge: c.well.edge === "none" ? null : resolveColor(c.well.edge) };
  },
};

export interface ResolvedControlMap {
  button: {
    readonly corner: (size: "sm" | "md" | "lg") => number;
    readonly shadow: ViewStyle["boxShadow"];
    readonly pressed: {
      readonly style: ViewStyle;
      readonly ink: string;
      readonly face: ResolvedFace | null;
    };
    /** A `tinted` toggle's wash while on: the style that paints it and the edge's colour. */
    readonly tinted: {
      readonly style: ViewStyle;
      readonly face: ResolvedFace | null;
      readonly edge: string;
    };
    readonly secondary: {
      /** Its resting face: a flat fill, or the raised control face with its edge and shadow. */
      readonly style: ViewStyle;
      /** Whether it rests on the raised face, whose states are `feedback`'s surfaces. */
      readonly raised: boolean;
      /** Its fill under the pointer; `null` where `feedback`'s state layer lies over it instead. */
      readonly hover: string | null;
      /** Its fill while pressed; `null` where `feedback`'s state layer lies over it instead. */
      readonly press: string | null;
      /** Its content's ink: the raised face's, the `secondary-foreground` pair, or the text's. */
      readonly ink: string;
    };
    readonly outline: {
      /** An outline control at rest: its edge, over a light fill or none. */
      readonly style: ViewStyle;
      /** The edge alone, also a rule's or a frame's beside one. */
      readonly edge: string;
      /** Its fill under the pointer; `null` where `feedback`'s state layer lies over it instead. */
      readonly hover: string | null;
      /** Its fill while pressed; `null` where `feedback`'s state layer lies over it instead. */
      readonly press: string | null;
      /** Its shadow while pressed; `null` where the resting one stays. */
      readonly pressShadow: NonNullable<ViewStyle["boxShadow"]> | null;
    };
    readonly destructive: {
      readonly edge: string | null;
      readonly style: ViewStyle;
      readonly ink: string;
    };
  };
  badge: {
    readonly corner: number;
    /** A badge inside a field: its corner, and its face and edge (`null` none). */
    readonly field: {
      readonly corner: number;
      readonly face: string | null;
      readonly edge: string | null;
    };
  };
  field: {
    readonly trigger: "field" | "button";
    readonly edges: "all" | "bottom";
    readonly width: number;
    readonly radius: number;
    readonly bottomRadius: number;
    readonly sideColor: string | null;
    readonly sideClass: string;
    readonly bottomColor: string;
    readonly bottomClass: string;
    readonly face: string;
    /** The resting face of the `soft` variant. */
    readonly softFace: string;
    /** The `soft` variant's face under the pointer; `null` keeps `softFace`. */
    readonly softHoverFace: string | null;
    /** The face under the pointer and with the keys; `null` keeps `face`. */
    readonly hoverFace: string | null;
    /** The edge under the pointer; `null` draws none. */
    readonly hoverEdge: string | null;
    readonly focusFace: string | null;
    /** The inner shadow of the surface `field.shade` names (`"none"` without one). */
    readonly shadow: ViewStyle["boxShadow"];
    readonly focusLine: boolean;
    readonly focusWidth: number;
    /** The role the edge shows the keys in. */
    readonly focusColor: "primary-line" | "ring";
    /** The keys show as the two-stroke edge, the theme's focus ring, or a halo `focusWidth` wide. */
    readonly focusShape: "edge" | "ring" | "halo";
  };
  choice: {
    readonly size: number;
    readonly box: number;
    readonly corner: number;
    /** A grid cell's corner (a calendar's day); `"full"` resolves past half any cell. */
    readonly cell: number;
    readonly face: string | null;
    /** The inner shadow of the surface `choice.shade` names (`"none"` without one). */
    readonly shadow: ViewStyle["boxShadow"];
    readonly edge: ResolvedChoiceEdge;
    readonly checkedStyle: ViewStyle | null;
    /** The check's ink on the chosen face. */
    readonly checkedInk: string;
    readonly radioStyle: ViewStyle | null;
    /** The chosen dot's ink; `null` follows the face (its pair, or `primary` in a bare ring). */
    readonly radioInk: string | null;
  };
  dot: {
    /** The ring between a host's container and the dot at rest. */
    readonly inset: number;
    /** The ring under the pointer. Equals `inset` when the theme sets no hover ring. */
    readonly hover: number;
    /** The ring while pressed. Equals `inset` when the theme sets no pressed ring. */
    readonly pressed: number;
    /**
     * The dot a host of this container draws: the container less twice each ring, in each state.
     * A radio passes `choice.box`, a progress step `choice.size`, a slider its thumb's size.
     */
    readonly dot: (container: number) => {
      readonly size: number;
      readonly hover: number;
      readonly pressed: number;
    };
    /** The stroke inside the dot (`null` draws none). */
    readonly edge: { readonly width: number; readonly color: string } | null;
    /** The slider thumb's inner dot (`null` leaves the thumb one disc). */
    readonly color: string | null;
  };
  switch: {
    readonly width: number;
    readonly height: number;
    readonly smallWidth: number;
    readonly smallHeight: number;
    /** The track's corner; `"full"` resolves past half any track. */
    readonly corner: number;
    /** The thumb's corner, on the same terms. */
    readonly thumbCorner: number;
    readonly trackOffFace: string;
    readonly trackOffShadow: NonNullable<ViewStyle["boxShadow"]>;
    readonly edge: ResolvedSwitchEdge;
    readonly thumbWidth: number;
    readonly thumbHeight: number;
    readonly thumbSmallWidth: number;
    readonly thumbSmallHeight: number;
    readonly thumbOnWidth: number;
    readonly thumbOnHeight: number;
    readonly thumbPressWidth: number;
    readonly thumbPressHeight: number;
    /** The thumb under the pointer; equals the resting thumb when the theme sets none. */
    readonly thumbHoverWidth: number;
    readonly thumbHoverHeight: number;
    /** The thumb's opacity while held (1: it stays opaque). */
    readonly thumbPressOpacity: number;
    readonly thumbStyle: (checked: boolean) => ViewStyle;
    /** The thumb's resolved face (platform props and GPU effect of a `{ surface }` fill), or `null` when it has none. */
    readonly thumbFace: (checked: boolean) => ResolvedFace | null;
  };
  track: {
    /** The groove's unfilled fill. */
    readonly face: string;
    /** The groove's edge and shaded inner shadow; `undefined` when it has neither. */
    readonly shadow: string | undefined;
    /** Whether the groove rests in a surface (`track.shade` is not `"none"`). */
    readonly hasShade: boolean;
    /** The groove's and its fill's corner; `"full"` resolves past half any groove. */
    readonly corner: number;
  };
  fill: {
    /** The resolved background gradient; `null` when the theme states no fill. */
    readonly gradient: string | null;
    /** The resolved edge colour; `null` when the theme draws no edge. */
    readonly edge: string | null;
    /** The resolved inner highlight shadow; `null` when the theme draws none. */
    readonly highlight: string | null;
    /** The gradient, edge and inner highlight as one style. */
    readonly style: ViewStyle;
  };
  slider: {
    /** The groove's thickness (`slider.height`). */
    readonly height: number;
    readonly band: number;
    /** The chosen part's own flat color, or `null` to draw the shared `fill`. */
    readonly range: string | null;
    /** The thumb's corner; `"full"` resolves past half any thumb. */
    readonly thumbCorner: number;
    readonly thumbWidth: number;
    readonly thumbHeight: number;
    readonly thumbDraggingWidth: number;
    readonly thumbDraggingHeight: number;
    /** The thumb's opacity while dragged (1: it stays opaque). */
    readonly thumbDraggingOpacity: number;
    readonly thumbStyle: ViewStyle;
    /** The thumb's resolved face (platform props and GPU effect of a `{ surface }` fill), or `null`. */
    readonly thumbFace: ResolvedFace | null;
    /** The thumb's fill while dragged, or `null` to keep `thumbStyle`'s. */
    readonly thumbDraggingFace: string | null;
    readonly hasThumbEdge: boolean;
    readonly thumbEdgeColor: string | null;
    readonly thumbShadow: string | undefined;
  };
  progress: {
    readonly height: number;
    readonly thinHeight: number;
    readonly sweep: "single" | "dual";
  };
  scrollbar: { readonly thickness: number };
  spinner: {
    readonly trackOpacity: number;
    readonly shape: "ring" | "arc" | "petals";
  };
  popup: { readonly corner: number };
  list: {
    readonly highlightClass: string;
    /**
     * The selected fill under `selected:` and `selected:hover:` (a chosen row keeps it under the
     * pointer), for a persistent selection (a listbox row, a tree's row, a table's row, a pagination
     * page).
     */
    readonly selectedClass: string;
    /**
     * The selected fill with no state prefix, for a slot map whose key already names the state
     * (a table's `rowSelected`): the app applies it where the row is selected.
     */
    readonly selectedFillClass: string;
    /**
     * The transient highlight fill with no state prefix, for a component that composes its own
     * variant around it (a calendar day with the keys): the highlight is not a selection.
     */
    readonly fillClass: string;
    /** Pointer-over wash (`list.item.hover`). */
    readonly hoverClass: string;
    /** The same wash as a color, for a row that paints it inline. */
    readonly hover: string;
    /** The selected fill as a color, for an opaque face that layers it before showing. */
    readonly selected: string;
    /** The selected-under-pointer fill as a color, for an opaque face that layers it before showing. */
    readonly selectedHover: string;
    /**
     * How a chosen row whose own view the component draws shows it: `class` is `selectedClass`, or
     * empty where the platform's selection material (`platformProps`, `selectedMaterial`) takes its
     * place. A row that takes classes only (a table's) reads `selectedClass`.
     */
    readonly selectedRow: { readonly class: string; readonly platformProps: PlatformMaterialProps };
    /**
     * The ink the highlight's fill takes: `accent-foreground` where the theme fills with `accent`
     * itself, else the text's own ink (a tint or a wash of another colour names no pair).
     */
    readonly highlightInk: string;
    /**
     * The ink the selected fill takes: `accent-foreground` where the theme fills with `accent`
     * itself, else the text's own ink (a tint or a wash of another colour names no pair).
     */
    readonly selectedInk: string;
    /** How a chosen row marks itself. */
    readonly selectedMark: "check" | "pill";
    /** A chosen row's title weight, for `group-selected:`; `null` keeps the rows' own. */
    readonly selectedWeight: number | null;
    /** A popup row's least height, alone and with a second line. */
    readonly rowHeight: { readonly title: number; readonly detail: number };
    /** Popup rows (Select, Combobox, Command, menus): the current row's wash, the chosen one's. */
    readonly option: {
      readonly highlightClass: string;
      readonly fillClass: string;
      /** The highlight wash as a color, for a row that paints it on a state of its own (a menu's). */
      readonly highlight: string;
      /** The chosen option's fill under `selected:`, a step below the highlight. */
      readonly selectedClass: string;
      /** The label's ink on the highlight: the theme's `option.ink`, the pair of a solid `primary` or `accent`, else the text's own. */
      readonly highlightInk: string;
      /**
       * The ink a row's notes, icons, mark and danger tone take on the highlight too: the theme's
       * `option.ink`, or `primary`'s pair where the highlight is solid `primary`, which no muted or
       * toned ink reads on; `null` where they keep their own.
       */
      readonly contentInk: string | null;
    };
  };
  tabs: {
    readonly track: ResolvedTrack;
    /** The selected tab's indicator, resolved as a surface is; `ink` is the selected label's. */
    readonly indicator: ResolvedSurface;
    /** The selected label's weight; `null`, the `label` weight. */
    readonly selectedWeight: number | null;
  };
  toolbar: { readonly track: ResolvedTrack };
  well: { readonly edge: string | null };
}
