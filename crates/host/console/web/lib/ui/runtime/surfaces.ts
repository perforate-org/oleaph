/**
 * Elevation, the semantic surface layers, the edge shadows they draw, and resolved faces.
 */
import type { BackdropMaterial, MacOsBackdrop, ViewStyle, WindowsProps } from "nsh";
import { platform } from "nsh";

import { parseCssColorToRgba } from "../effects";
import {
  clampIntensity,
  DEFAULT_MATERIAL_INTENSITY,
  effectiveMaterialOpacity,
  type Material,
  materialHighlightCss,
  materialOf,
  resolveMaterialIntensity,
} from "../materials";
import type {
  AnyColorKey,
  ControlFaceRole,
  ControlsSpec,
  ElevationScale,
  FaceExpr,
  ModeOrFlat,
  ShadowExpr,
  ShadowPart,
  SheenSpec,
  SurfaceLayer,
  SurfaceRole,
  SurfaceSpec,
  WindowBackdrop,
  WindowContentSpec,
} from "../spec";
import { colors, resolveColor, resolveTokenAliases } from "./colors";
import {
  type ChromePart,
  type Layer,
  LAYER_DEFAULT_PART,
  layerMaterialMode,
  type LayerPart,
  LAYERS,
  macosMaterial,
  type ModalPart,
  type PopoverPart,
} from "./layers";
import { resolveCorner, snapStroke, stroke } from "./metrics";
import {
  activeSpec,
  activeTheme,
  cache,
  declaredWindowBackdrop,
  isDark,
  materialIntensity,
  readMode,
  terminal,
  tier,
  windowBackdrop,
} from "./state";

export { macosMaterial, materialMode } from "./layers";

/** Default edge width in points for the track/thumb edge shadow helpers: one point, on whole device pixels. */
export const EDGE_WIDTH = 1;

/** Where a material surface is drawn: in a view or a popup. */
export type MaterialHost = "view" | "popup";

/** How a material surface draws: the window material, system glass, native material, CSS fill, or the Solid opaque fill. */
export type MaterialMode = "window" | "glass" | "native" | "css" | "opaque";

/**
 * Extra context of `materialMode`: the terminal draws none, `touch` overrides the run's input tier,
 * and the declared/theme window materials enable the `window` rung on the window frame.
 */
export interface MaterialModeOptions {
  readonly terminal?: boolean;
  readonly touch?: boolean;
  readonly declaredWindowBackdrop?: WindowBackdrop;
  readonly themeWindowBackdrop?: WindowBackdrop;
}

/** Active appearance shadow scale. */
function elevationScale(): ElevationScale {
  const m = cache();
  if (m.scale === undefined) {
    const scale = activeSpec().elevation;
    m.scale = isDark() ? scale.dark : scale.light;
  }
  return m.scale;
}

export function resolveShadow(shadow: ShadowExpr | undefined): string | undefined {
  if (shadow === undefined) return undefined;
  if (shadow === null) return "none";
  if (typeof shadow === "string") {
    if (shadow in elevationScale()) {
      return resolveTokenAliases(elevationScale()[shadow as ShadowPart] ?? "none");
    }
    return resolveTokenAliases(shadow);
  }
  const scale = elevationScale();
  const parts = shadow
    .map((part) => scale[part])
    .filter((s): s is string => typeof s === "string" && s.length > 0)
    .map((s) => resolveTokenAliases(s));
  return parts.length > 0 ? parts.join(", ") : "none";
}

export interface PlatformMaterialProps {
  ios?: { backdropMaterial: BackdropMaterial };
  macos?: { backdrop: MacOsBackdrop };
  windows?: WindowsProps;
  android?: { elevation?: number };
}

export interface ResolvedSurface {
  /**
   * The standalone style of the surface: a single-channel view stays visible without platform
   * material props (native/glass/css fall back to the layer's opaque background). Read
   * `materialStyle` when the view also carries the platform material props (`SurfaceFrame`,
   * `popupHost`).
   */
  readonly style: ViewStyle;
  /**
   * The style of the material itself: under native/glass/css it is the material as drawn (tint,
   * opacity and filter under css; the bare material under native/glass), while `style` paints the
   * standalone Solid surface.
   */
  readonly materialStyle: ViewStyle;
  readonly ink: string;
  readonly platformProps: PlatformMaterialProps;
  /**
   * The semantic role the surface was resolved for (`resolveSurface`); absent for a surface
   * compiled from a spec alone (`control("tabs").indicator`).
   */
  readonly role?: SurfaceRole;
  /** The control face the surface was resolved for (`controlFace(face)`); absent otherwise. */
  readonly face?: ControlFaceRole;
  /**
   * The request the surface was resolved for (`resolveSurface(request)`); absent for control
   * faces and surfaces compiled from a spec alone.
   */
  readonly request?: SurfaceRequest;
  /** The material this layer declares, resolved for the active appearance; `null` when it declares none. */
  readonly material: Material | null;
  /** How the material draws in this host, or `"opaque"` (Solid) when there is no material to draw. */
  readonly materialMode: MaterialMode;
}

const px = (n: number): string => (n === 0 ? "0" : `${n}px`);

/** A sheen entry as an inset `boxShadow` part: `inset 0 1px 0 <color>`. */
function sheenShadow(sheen: SheenSpec, color: string): string {
  const spread = sheen.spread ? ` ${px(sheen.spread)}` : "";
  return `inset ${px(sheen.x ?? 0)} ${px(sheen.y)} ${px(sheen.blur)}${spread} ${color}`;
}

/** The layer's role on this run's input tier (`pointer` → `role`, `touch` → `touchRole`). */
export function layerRole(layer: Layer): SurfaceRole | null {
  const spec = LAYERS[layer];
  return tier === "touch" ? spec.touchRole : spec.role;
}

/** The layer's material host on this run's input tier. */
export function layerHost(layer: Layer): MaterialHost {
  const spec = LAYERS[layer];
  return tier === "touch" ? spec.host.touch : spec.host.desktop;
}

/** The stacking layer each role paints in on a normal view (`resolveSurface`). */
const HOME_LAYER: Readonly<Record<SurfaceRole, Layer>> = {
  card: "base",
  inset: "base",
  chrome: "chrome",
  dock: "dock",
  modal: "modal",
  overlay: "toast",
  hint: "tooltip",
};

/** The host a normal view runs in. */
const VIEW_HOST: MaterialHost = "view";

/** Where a surface's material draws: its stacking layer and the host that layer runs in. */
interface SurfacePlace {
  readonly layer: Layer;
  readonly host: MaterialHost;
  readonly part?: LayerPart;
}

export function compileSurfaceLayer(
  layer: SurfaceLayer,
  options: CompileOptions = {},
): ResolvedSurface {
  const place: SurfacePlace = {
    layer: options.role === undefined ? "base" : HOME_LAYER[options.role],
    host: VIEW_HOST,
  };
  return compileSurfaceLayerAt(layer, options, place);
}

/** The sides whose stroke differs from `border`, as the border colors that draw them. */
type EdgeSides = {
  readonly borderTopColor?: string;
  readonly borderBottomColor?: string;
};

/**
 * The sides a layer states apart from `border`, as border colors. A side equal to `border` (or
 * transparent, which draws nothing) is left out.
 */
function edgeSides(layer: SurfaceLayer): EdgeSides {
  const border = resolveColor(layer.border);
  const out: { borderTopColor?: string; borderBottomColor?: string } = {};
  const side = (expr: SurfaceLayer["borderTop"], key: "borderTopColor" | "borderBottomColor") => {
    const color = resolveColor(expr);
    if (color === null || color === "transparent" || color === border) return;
    out[key] = color;
  };
  side(layer.borderTop, "borderTopColor");
  side(layer.borderBottom, "borderBottomColor");
  return out;
}

/** NSH's full-strength system material blur radius in points. */
const IOS_MATERIAL_BLUR_PX = 30;

/**
 * NSH picks the light or dark variant of an iOS material from the view's background, and none
 * reads as light. A material without a tint lays its layer's own fill this faintly: enough to
 * name the variant, too little to see.
 */
const IOS_MATERIAL_SCHEME_ALPHA = 0.01;

interface CompileOptions {
  /** Draw the elevation (shadow). Default `true`. */
  readonly elevation?: boolean;
  /** The role's own ink, read where the layer states none. Default `foreground`. */
  readonly ink?: AnyColorKey;
  /** The semantic role being compiled, when compiled for one. */
  readonly role?: SurfaceRole;
  /** Whether this layer sits inside another glass surface. Default `false`. */
  readonly nested?: boolean;
  /** Own material intensity override (0..1), over the layer's `intensity`. */
  readonly intensity?: number;
  /** System glass answers a press by itself. Default `false`. */
  readonly interactive?: boolean;
}

/**
 * The ink each role's content wears where the layer states no `foreground`: a card's text is the
 * card's ink, a floating face's text the popover's.
 */
const ROLE_INK: Partial<Record<SurfaceRole, AnyColorKey>> = {
  card: "card-foreground",
  overlay: "popover-foreground",
};

/** Layers that read page content beneath them and so keep the reading opacity floor. */
const READING_LAYERS: ReadonlySet<Layer> = new Set(["modal", "popover", "toast", "tooltip"]);

/** The translucent fill of the CSS rung and of a Windows popup: the layer's own background at
 * the material's effective opacity. */
function materialFillColor(layer: SurfaceLayer, opacity: number): string {
  const fill = resolveColor(layer.background) ?? colors.background;
  const [r, g, b, a] = parseCssColorToRgba(fill, 1);
  return `rgba(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)}, ${a * opacity})`;
}

function compileSurfaceLayerAt(
  layer: SurfaceLayer,
  options: CompileOptions,
  place: SurfacePlace,
): ResolvedSurface {
  const { elevation = true, nested = false, interactive = false } = options;
  const style: ViewStyle = {};
  const materialName = layer.material ?? null;
  const ownIntensity = options.intensity ?? layer.intensity ?? DEFAULT_MATERIAL_INTENSITY;
  const material =
    materialName === null
      ? null
      : materialOf(
          activeTheme(),
          materialName,
          resolveMaterialIntensity(materialIntensity(), ownIntensity),
          { reading: READING_LAYERS.has(place.layer) },
        );
  const mode: MaterialMode = layerMaterialMode(
    platform.os,
    platform.version,
    place.layer,
    place.host,
    nested,
    material,
    {
      terminal,
      declaredWindowBackdrop: declaredWindowBackdrop(),
      themeWindowBackdrop: windowBackdrop(),
    },
    place.part,
  );

  const scheme = isDark() ? "dark" : "light";
  if (material !== null && (mode === "glass" || mode === "native" || mode === "css")) {
    if (mode === "css" || (mode === "native" && platform.os === "windows")) {
      // CSS paints the material's fill over the layer's own background; Windows' popup backdrop is
      // a bare blur under that same fill, so the shared opacity floor keeps both readable.
      const opacity = effectiveMaterialOpacity(material, scheme, {
        reading: READING_LAYERS.has(place.layer),
        linux: platform.os === "linux",
      });
      style.backgroundColor = materialFillColor(layer, opacity);
    } else if (mode === "native" && platform.os === "ios") {
      const fill = resolveColor(layer.background) ?? colors.background;
      const [r, g, b] = parseCssColorToRgba(fill, 1);
      style.backgroundColor = `rgba(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)}, ${IOS_MATERIAL_SCHEME_ALPHA})`;
    }
  } else if (mode !== "window") {
    const bg = resolveColor(layer.background);
    if (bg !== null) style.backgroundColor = bg;
  }
  if (mode !== "window" && layer.gradient) {
    style.backgroundImage = resolveTokenAliases(layer.gradient);
  }
  if (mode === "css" && material !== null) {
    if (material.glass !== undefined && layer.gradient === undefined) {
      style.backgroundImage = materialHighlightCss(material, scheme).gradient;
    }
    if (platform.os === "web" || platform.os === "windows") {
      style.backdropFilter = `blur(${material.blur}px) saturate(${material.saturate})`;
    } else if (platform.os === "android") {
      style.backdropFilter = `blur(${material.blur}px)`;
    }
  }
  const boxShadow = elevation && mode !== "window" ? resolveShadow(layer.shadow) : undefined;
  if (boxShadow !== undefined) style.boxShadow = boxShadow;
  const border = resolveColor(layer.border);
  if (border !== null) style.borderColor = border;
  Object.assign(style, edgeSides(layer));

  const platformProps: PlatformMaterialProps = {};
  if (mode !== "window" && elevation && typeof layer.elevation === "number") {
    platformProps.android = { elevation: layer.elevation };
  }
  if (material !== null && mode === "glass") {
    style.glassEffect =
      interactive && material.glass ? `${material.glass} interactive` : material.glass;
  } else if (material !== null && mode === "native") {
    switch (platform.os) {
      case "ios": {
        platformProps.ios = { backdropMaterial: material.ios };
        // `backdropMaterial` only names the material a `backdropFilter` blur draws: without one iOS
        // draws nothing; 30pt is NSH's full system material strength.
        style.backdropFilter = `blur(${IOS_MATERIAL_BLUR_PX}px)`;
        break;
      }
      case "macos": {
        const backdrop = macosMaterial(place.layer, place.host, tier === "touch", place.part);
        if (backdrop !== null) platformProps.macos = { backdrop };
        break;
      }
      case "windows":
        platformProps.windows = { backdrop: { material: "blur" } };
        break;
      case "android":
      case "linux":
      case "web":
        break;
    }
  }

  // Inner light.
  const sheens = mode === "window" ? [] : (layer.sheen ?? []);
  const lights = sheens.flatMap((s) => {
    const color = resolveColor(s.color);
    return color ? [{ s, color }] : [];
  });
  if (lights.length > 0) {
    const highlight = lights.map(({ s, color }) => sheenShadow(s, color)).join(", ");
    const existing = style.boxShadow;
    if (typeof existing === "string" && existing !== "none") {
      style.boxShadow = `${highlight}, ${resolveTokenAliases(existing)}`;
    } else {
      style.boxShadow = highlight;
    }
  } else if (mode === "css" && material?.glass !== undefined && (layer.sheen ?? []).length === 0) {
    const highlight = materialHighlightCss(material, scheme).top;
    const existing = style.boxShadow;
    if (typeof existing === "string" && existing !== "none") {
      style.boxShadow = `${highlight}, ${resolveTokenAliases(existing)}`;
    } else {
      style.boxShadow = highlight;
    }
  }

  const ink = resolveColor(layer.foreground) ?? resolveColor(options.ink) ?? colors.foreground;
  const materialStyle: ViewStyle = style;
  const standaloneStyle: ViewStyle =
    material !== null && (mode === "glass" || mode === "native" || mode === "css")
      ? { ...style, backgroundColor: resolveColor(layer.background) ?? colors.background }
      : style;
  // The CSS blur would only be drawn behind an opaque fill.
  if (mode === "css") delete standaloneStyle.backdropFilter;
  return {
    style: standaloneStyle,
    materialStyle,
    ink,
    platformProps,
    material,
    materialMode: mode,
  };
}

export function mergeSurfaceSpec(spec: SurfaceSpec): SurfaceLayer {
  const m = cache();
  const cached = m.merged.get(spec);
  if (cached !== undefined) return cached;
  const mode = isDark() ? "dark" : "light";
  const merged = { ...spec, ...spec[mode] };
  m.merged.set(spec, merged);
  return merged;
}

/** The in-flow surface roles (`card`, `inset`): on the page, not in a stacking layer. */
export type ViewSurfaceRole = "card" | "inset";

/** What `resolveSurface` resolves: an in-flow role, or a stacking layer with its host and material. */
export type SurfaceRequest = {
  /** Whether the surface sits inside another glass surface. Default `false`. */
  readonly nested?: boolean;
  /** Whether to draw the elevation (shadow). Default `true`. */
  readonly elevation?: boolean;
  /**
   * The surface is a control: system glass answers a press by itself (NSH `glassEffect`'s
   * `interactive`). It changes nothing where the surface draws no glass. Default `false`.
   */
  readonly interactive?: boolean;
} & (
  | {
      readonly role: ViewSurfaceRole;
      readonly layer?: never;
      readonly host?: never;
      readonly intensity?: never;
      readonly part?: never;
    }
  | {
      readonly layer: "chrome";
      readonly role?: never;
      /** The host the material draws in, over the layer's own host on this run's tier. */
      readonly host?: MaterialHost;
      /** Own intensity of the layer's material, 0 to 1, over the surface's `intensity`. */
      readonly intensity?: number;
      /** The named part of the window frame; defaults to `"sidebar"`. */
      readonly part?: ChromePart;
    }
  | {
      readonly layer: "popover";
      readonly role?: never;
      readonly host?: MaterialHost;
      readonly intensity?: number;
      /** The named part of the popover layer; defaults to `"menu"`. */
      readonly part?: PopoverPart;
    }
  | {
      readonly layer: "modal";
      readonly role?: never;
      readonly host?: MaterialHost;
      readonly intensity?: number;
      /** The named part of the modal layer; defaults to `"dialog"`. */
      readonly part?: ModalPart;
    }
  | {
      /** Any layer, drawn as its default part. */
      readonly layer: SurfaceLayerName;
      readonly role?: never;
      readonly host?: MaterialHost;
      readonly intensity?: number;
      readonly part?: never;
    }
);

function isViewRole(role: SurfaceRole): role is ViewSurfaceRole {
  return role === "card" || role === "inset";
}

function requestKey(request: SurfaceRequest): string {
  const nested = request.nested ? "1" : "0";
  const elevation = request.elevation === false ? "0" : "1";
  const interactive = request.interactive ? "1" : "0";
  if (request.role !== undefined) {
    return `role:${request.role}|n:${nested}|e:${elevation}|i:${interactive}`;
  }
  const host = request.host ?? "own";
  const intensity =
    request.intensity === undefined ? "default" : String(clampIntensity(request.intensity));
  const part =
    request.layer === "chrome" || request.layer === "popover" || request.layer === "modal"
      ? (request.part ?? LAYER_DEFAULT_PART[request.layer])
      : "";
  return `layer:${request.layer}|n:${nested}|e:${elevation}|i:${interactive}|h:${host}|s:${intensity}|p:${part}`;
}

/**
 * Resolve a surface from one request: an in-flow role (`card`, `inset`) in a normal view, or a
 * stacking layer (`chrome`, `dock`, `modal`, `popover`, `toast`, `tooltip`) with its host and
 * optional intensity override.
 */
export function resolveSurface(request: SurfaceRequest): ResolvedSurface {
  const m = cache();
  const key = requestKey(request);
  const cached = m.surfaces.get(key);
  if (cached !== undefined) return cached;
  const nested = request.nested ?? false;
  const elevation = request.elevation ?? true;
  let role: SurfaceRole;
  let place: SurfacePlace;
  let intensity: number | undefined;
  if (request.role !== undefined) {
    role = request.role;
    place = { layer: HOME_LAYER[request.role], host: VIEW_HOST };
  } else {
    const resolved = layerRole(request.layer);
    if (resolved === null) throw new Error(`layer ${request.layer} has no surface role`);
    role = resolved;
    const part =
      request.layer === "chrome" || request.layer === "popover" || request.layer === "modal"
        ? (request.part ?? LAYER_DEFAULT_PART[request.layer])
        : undefined;
    place = {
      layer: request.layer,
      host: request.host ?? layerHost(request.layer),
      ...(part === undefined ? {} : { part }),
    };
    intensity = request.intensity === undefined ? undefined : clampIntensity(request.intensity);
  }
  const out: ResolvedSurface = {
    ...compileSurfaceLayerAt(
      mergeSurfaceSpec(activeSpec().surfaces[role]),
      { ink: ROLE_INK[role], nested, elevation, intensity, interactive: request.interactive },
      place,
    ),
    role,
    request,
  };
  m.surfaces.set(key, out);
  return out;
}

/**
 * A part that leaves its usual ground for the system's own material: only where the theme asks for
 * it (`window.parts: "system"`) and macOS draws it, else `null` and the component keeps its ground.
 */
function systemPart(request: SurfaceRequest): ResolvedSurface | null {
  if (platform.os !== "macos" || activeSpec().window?.parts !== "system") return null;
  const surface = resolveSurface(request);
  return surface.materialMode === "native" ? surface : null;
}

/** The header of a content column in the system's header material, or `null` (it keeps the page's fill). */
export function contentHeaderSurface(): ResolvedSurface | null {
  return systemPart({ layer: "chrome", host: VIEW_HOST, part: "header" });
}

/** A full-window viewer's ground in the system's full-screen material, or `null` (it keeps its opaque ground). */
export function fullscreenModalSurface(): ResolvedSurface | null {
  return systemPart({ layer: "modal", host: VIEW_HOST, part: "fullscreen" });
}

/** The pane layer a theme draws over the window material (`window.content`). */
export interface WindowContentSurfaceOptions {
  /** Whether the pane sits beside a sidebar and so owns the top-left corner and its edges. */
  readonly rounded?: boolean;
}

/**
 * The active theme's content-pane layer over a window material, or `null` when the theme does
 * not state one or the window material is not in effect. Only the pane's top and left edges and
 * its top-left corner are drawn, matching WinUI's NavigationView content grid.
 */
export function windowContentSurface(options: WindowContentSurfaceOptions = {}): ViewStyle | null {
  if (resolveSurface({ layer: "chrome", host: VIEW_HOST }).materialMode !== "window") return null;
  const content: WindowContentSpec | undefined = activeSpec().window?.content;
  if (content === undefined) return null;
  const face = resolveColor(readMode(content.face));
  if (face === null) return null;
  const rounded = options.rounded !== false;
  const corner = rounded && content.corner !== undefined ? resolveCorner(content.corner) : null;
  const edge =
    rounded && content.edge !== "none" && content.edge !== undefined
      ? resolveColor(readMode(content.edge))
      : null;
  return {
    backgroundColor: face,
    ...(corner === null ? {} : { borderTopLeftRadius: corner }),
    ...(edge === null || edge === "transparent"
      ? {}
      : {
          borderTopWidth: stroke.hairline,
          borderLeftWidth: stroke.hairline,
          borderTopColor: edge,
          borderLeftColor: edge,
        }),
  };
}

/** A stacking layer that has a role (`chrome`, `dock`, `modal`, `popover`, `toast`, `tooltip`). */
export type SurfaceLayerName = Exclude<Layer, "base" | "sticky">;

function controlFaceKey(face: ControlFaceRole, nested: boolean): string {
  return `face:${face}|${nested ? "1" : "0"}`;
}

/** A control face resolved for a normal view: the same shape as `resolveSurface`, plus its face name. */
export interface ResolvedControlFace extends Omit<ResolvedSurface, "role" | "face"> {
  readonly face: ControlFaceRole;
}

/**
 * Resolve one of the controls' own faces (`primary`, `raised`) as it draws in a normal view: a
 * filled primary control's face or a raised resting control's face.
 */
export function controlFace(
  face: ControlFaceRole,
  options?: { readonly nested?: boolean },
): ResolvedControlFace {
  const m = cache();
  const nested = options?.nested ?? false;
  const key = controlFaceKey(face, nested);
  const cached = m.surfaces.get(key);
  if (cached !== undefined) return cached as ResolvedControlFace;
  const layer = compileSurfaceLayerAt(
    mergeSurfaceSpec(activeSpec().controls.face[face]),
    { nested },
    { layer: "base", host: VIEW_HOST },
  );
  const out: ResolvedControlFace = {
    ...layer,
    // A control always keeps its border width, so a face with no border states a transparent one:
    // left out, the engine's own border colour would show and the face would look a point smaller.
    style: { borderColor: "transparent", ...layer.style },
    face,
  };
  m.surfaces.set(key, out);
  return out;
}

/** The bottom edge a surface role states, as its resolved stroke color; `null` when it draws none. */
export function surfaceBorderBottom(role: SurfaceRole): string | null {
  const color = resolveColor(mergeSurfaceSpec(activeSpec().surfaces[role]).borderBottom);
  return color === null || color === "transparent" ? null : color;
}

/** Whether a surface draws a bevel: a top or bottom side in a color other than its `border`. */
export function surfaceHasEdgeLine(role: SurfaceRole): boolean {
  return Object.keys(edgeSides(mergeSurfaceSpec(activeSpec().surfaces[role]))).length > 0;
}

/** Width in points for a surface border (`0` when `"transparent"` or absent, else `stroke.hairline`). */
export function surfaceBorderWidth(borderColor: string | undefined): number {
  return !borderColor || borderColor === "transparent" ? 0 : stroke.hairline;
}

/** A resolved slider/progress fill: its gradient, edge and inner highlight, and the style that paints them. */
interface ResolvedFill {
  /** The resolved background gradient; `null` when the surface states no fill. */
  readonly gradient: string | null;
  /** The resolved edge colour; `null` when the theme draws no edge. */
  readonly edge: string | null;
  /** The resolved inner highlight shadow; `null` when the theme draws none. */
  readonly highlight: string | null;
  /** The fill's style: its gradient (and background), edge width/colour and inner highlight. */
  readonly style: ViewStyle;
}

/** Resolve the `fill` recipe: `gradient: null` keeps the primary control face's own fill. */
export function resolveFill(f: ControlsSpec["fill"]): ResolvedFill {
  const primary = controlFace("primary").style;
  const fallback =
    primary.backgroundImage ??
    (typeof primary.backgroundColor === "string"
      ? `linear-gradient(180deg, ${primary.backgroundColor} 0%, ${primary.backgroundColor} 100%)`
      : null);
  const written = readMode(f.gradient);
  const gradient = written === null ? fallback : resolveTokenAliases(written);
  // Keep the primary face's background colour under a surface gradient, as `controlFace().style` had it.
  const background =
    written === null && primary.backgroundImage && typeof primary.backgroundColor === "string"
      ? primary.backgroundColor
      : undefined;
  const edge = resolveColor(readMode(f.edge));
  const highlightSpec = readMode(f.highlight);
  const highlight = highlightSpec === "none" ? null : (resolveShadow(highlightSpec) ?? null);
  return {
    gradient,
    edge,
    highlight,
    style: {
      ...(background === undefined ? {} : { backgroundColor: background }),
      ...(gradient === null ? {} : { backgroundImage: gradient }),
      ...(edge === null ? { borderWidth: 0 } : { borderWidth: stroke.control, borderColor: edge }),
      ...(highlight === null ? {} : { boxShadow: highlight }),
    },
  };
}

/** Resolved progress/slider run fill, from the active theme's `fill` recipe. */
export function fillStyle(): ViewStyle {
  return resolveFill(activeSpec().controls.fill).style;
}

function edgeShadow(
  borderColor: string | undefined,
  boxShadow: string | undefined,
  width: number,
  inset: boolean,
): string {
  const line =
    borderColor && borderColor !== "transparent"
      ? `${inset ? "inset " : ""}0 0 0 ${snapStroke(width)}px ${borderColor}`
      : undefined;
  const shade = boxShadow && boxShadow !== "none" ? boxShadow : undefined;
  const parts = [line, shade].filter((p): p is string => p !== undefined);
  return parts.length === 0 ? "none" : parts.join(", ");
}

export function optionalEdgeShadow(
  borderColor: string | undefined,
  boxShadow: string | undefined,
  width: number,
): string | undefined {
  const resolved = edgeShadow(borderColor, boxShadow, width, true);
  return resolved === "none" ? undefined : resolved;
}

/** Hairline inset shadow line inside a track's own `boxShadow`. */
export function insetEdge(
  borderColor: string | undefined,
  boxShadow: string | undefined,
  width = EDGE_WIDTH,
): string {
  return edgeShadow(borderColor, boxShadow, width, true);
}

/** Hairline outer shadow line around a handle's `boxShadow`. */
export function outerEdge(
  borderColor: string | undefined,
  boxShadow: string | undefined,
  width = EDGE_WIDTH,
): string {
  return edgeShadow(borderColor, boxShadow, width, false);
}

function roleSurface(role: SurfaceRole): ResolvedSurface {
  if (isViewRole(role)) return resolveSurface({ role });
  return resolveSurface({ layer: HOME_LAYER[role] as SurfaceLayerName, host: "view" });
}

/** Resolved face for a control slot (`style` when surface or color, plus resolved `backgroundColor` & `borderColor` & `ink`). */
export interface ResolvedFace {
  readonly kind: "surface" | "color";
  readonly style: ViewStyle;
  readonly color: string;
  readonly borderColor?: string;
  readonly ink?: string;
  /** Native material props, `{}` for a plain color. */
  readonly platformProps: PlatformMaterialProps;
  /** The resolved surface a `{ surface }` face names, else `null`. */
  readonly surface: ResolvedSurface | null;
}

export function resolveFaceExpr(expr: FaceExpr | "none" | null | undefined): ResolvedFace | null {
  if (expr === undefined || expr === null || expr === "none") return null;
  if (typeof expr === "object" && ("surface" in expr || "face" in expr)) {
    const s = "surface" in expr ? roleSurface(expr.surface) : controlFace(expr.face);
    return {
      kind: "surface",
      style: s.style,
      color: (s.style.backgroundColor as string | undefined) ?? "transparent",
      borderColor: s.style.borderColor as string | undefined,
      ink: s.ink,
      platformProps: s.platformProps,
      surface: s,
    };
  }
  const color = resolveColor(expr);
  if (color === null) return null;
  return {
    kind: "color",
    style: { backgroundColor: color },
    color,
    platformProps: {},
    surface: null,
  };
}

/** A face's fill alone (`{ surface }` takes that surface's background). */
function resolveFaceFill(expr: FaceExpr | "none" | null | undefined): string | null {
  return resolveFaceExpr(expr)?.color ?? null;
}

/**
 * A face expression's fill as a CSS color, at the active appearance: `{ surface }` takes the
 * surface's background, `"none"` and `null` are `null`.
 */
export function faceColor(expr: ModeOrFlat<FaceExpr | "none">): string | null {
  return resolveFaceFill(readMode(expr));
}
