/**
 * Stacking layers: the structure the library owns, ahead of the theme's surface roles. A theme
 * fills only the seven `SurfaceRole` values; the runtime derives the role, host and platform
 * channel from the layer (`docs/theme.md`). The table and the material ladder stay free of the
 * NSH runtime imports so build scripts can render the generated docs page from the same source.
 */
import type { MacOsBackdrop } from "nsh";

import type { Material } from "../materials";
import type { ShadowPart, SurfaceRole } from "../spec";
import type { MaterialHost, MaterialMode, MaterialModeOptions } from "./surfaces";

/** The eight stacking layers, in stacking order. */
export type Layer =
  "base" | "sticky" | "chrome" | "dock" | "modal" | "popover" | "toast" | "tooltip";

/** Parts a chrome surface can name; each picks a system material for the role it draws in. */
export type ChromePart = "sidebar" | "titlebar" | "header";
/** Parts a popover surface can name. */
export type PopoverPart = "menu" | "popover";
/** Parts a modal surface can name. */
export type ModalPart = "dialog" | "fullscreen";

/** The named part of each layer that has parts. */
interface LayerParts {
  readonly chrome: ChromePart;
  readonly popover: PopoverPart;
  readonly modal: ModalPart;
}

/** A named part of a stacking layer (`SurfaceRequest.part`). */
export type LayerPart = ChromePart | PopoverPart | ModalPart;

/** The default part of a layer that has parts (`undefined` for layers without parts). */
export const LAYER_DEFAULT_PART: { readonly [L in keyof LayerParts]: LayerParts[L] } = {
  chrome: "sidebar",
  popover: "menu",
  modal: "dialog",
};

/** How a part's material draws on Windows. */
type WindowsPartDraw = "window" | "popup-blur" | "surface";

/** One row of the part table: the macOS material name and the Windows drawing. */
interface PartMaterial {
  readonly macos: NonNullable<MacOsBackdrop["material"]>;
  readonly windows: WindowsPartDraw;
}

/** The structural part table, shared by the theme runtime and the materials docs generator. */
export const PART_MATERIALS: {
  readonly chrome: { readonly [P in ChromePart]: PartMaterial };
  readonly popover: { readonly [P in PopoverPart]: PartMaterial };
  readonly modal: { readonly [P in ModalPart]: PartMaterial };
} = {
  chrome: {
    sidebar: { macos: "sidebar", windows: "window" },
    titlebar: { macos: "titlebar", windows: "window" },
    header: { macos: "headerView", windows: "surface" },
  },
  popover: {
    menu: { macos: "menu", windows: "popup-blur" },
    popover: { macos: "popover", windows: "popup-blur" },
  },
  modal: {
    // The system's `sheet` material is opaque; `popover` is the thickest that lets the page through.
    dialog: { macos: "popover", windows: "surface" },
    fullscreen: { macos: "fullScreenUI", windows: "surface" },
  },
};

export interface LayerSpec {
  /** Stacking order 0..7, in the order the layers are listed. */
  readonly order: number;
  /** Role on desktop (pointer): `base`/`sticky` have none. */
  readonly role: SurfaceRole | null;
  /** Role on touch: `popover` becomes a `modal` sheet; the rest match `role`. */
  readonly touchRole: SurfaceRole | null;
  readonly host: { readonly desktop: MaterialHost; readonly touch: MaterialHost };
  /** True only for `chrome`: the window frame itself, with no app content beneath it. */
  readonly windowLevel: boolean;
  /** True only for `modal`: the page waits behind a scrim. */
  readonly scrim: boolean;
  /**
   * The elevation part a floating layer's shadow expresses (documents/assertions only; a role's
   * theme spec states its own shadow): dock `md`, modal `xl`, popover `lg`, toast `lg`,
   * tooltip `sm`; `base` follows its role, the rest are `null`.
   */
  readonly shadow: ShadowPart | null;
}

/** The authoritative layer table (`docs/theme.md`, 层级与材质). */
export const LAYERS: Readonly<Record<Layer, LayerSpec>> = {
  base: {
    order: 0,
    role: null,
    touchRole: null,
    host: { desktop: "view", touch: "view" },
    windowLevel: false,
    scrim: false,
    shadow: null,
  },
  sticky: {
    order: 1,
    role: null,
    touchRole: null,
    host: { desktop: "view", touch: "view" },
    windowLevel: false,
    scrim: false,
    shadow: null,
  },
  chrome: {
    order: 2,
    role: "chrome",
    touchRole: "chrome",
    host: { desktop: "view", touch: "view" },
    windowLevel: true,
    scrim: false,
    shadow: null,
  },
  dock: {
    order: 3,
    role: "dock",
    touchRole: "dock",
    host: { desktop: "view", touch: "view" },
    windowLevel: false,
    scrim: false,
    shadow: "md",
  },
  modal: {
    order: 4,
    role: "modal",
    touchRole: "modal",
    host: { desktop: "view", touch: "view" },
    windowLevel: false,
    scrim: true,
    shadow: "xl",
  },
  popover: {
    order: 5,
    role: "overlay",
    touchRole: "modal",
    host: { desktop: "popup", touch: "view" },
    windowLevel: false,
    scrim: false,
    shadow: "lg",
  },
  toast: {
    order: 6,
    role: "overlay",
    touchRole: "overlay",
    host: { desktop: "view", touch: "view" },
    windowLevel: false,
    scrim: false,
    shadow: "lg",
  },
  tooltip: {
    order: 7,
    role: "hint",
    touchRole: "hint",
    host: { desktop: "popup", touch: "view" },
    windowLevel: false,
    scrim: false,
    shadow: "sm",
  },
};

/** Whether the OS version draws NSH `glassEffect`: iOS/macOS 26+, Android 13+ (API 33). An absent version counts as current. */
function supportsGlassEffect(platformOs: string, version: string): boolean {
  if (platformOs !== "ios" && platformOs !== "macos" && platformOs !== "android") return false;
  const major = Number.parseInt(version, 10);
  if (!Number.isFinite(major) || major <= 0) return true;
  return platformOs === "android" ? major >= 33 : major >= 26;
}

/** Whether the Android version draws the CSS rung: Android 12+ (API 31). An absent version counts as current. */
function supportsCssFill(platformOs: string, version: string): boolean {
  if (platformOs !== "android") return false;
  const major = Number.parseInt(version, 10);
  if (!Number.isFinite(major) || major <= 0) return true;
  return major >= 31;
}

/**
 * The one ladder deciding how a surface material draws, top-down, stopping at the first hit:
 *
 * 1. `window`: the window frame (`chrome`) on macOS/Windows, when both the app declared a window
 *    material (`nsh.json`'s `window.backdrop`) and the active theme asks for one. The theme's
 *    material is not drawn: the system window material shows through with only the border.
 * 2. `glass`: `spec.glass` is set, the layer allows glass (`chrome` / `dock`) and the platform
 *    draws `glassEffect` (iOS/macOS 26+, Android 13+).
 * 3. `native`: iOS `backdropMaterial`; macOS view/popup backdrop; Windows popup Acrylic.
 * 4. `css`: the platform draws no system material, so the material's tint, opacity and filter are
 *    drawn in CSS: web (view and popup), Linux (view and popup, fill only), Windows views, and
 *    Android 12+ (API 31+) views.
 * 5. `opaque`: the final Solid rung — nested in another material, terminal, a layer with no
 *    material, an iOS popup, an Android popup, Android 11 and older, and unknown platforms.
 *
 * `windowLevel` is true for a surface on the window frame itself (`chrome`), with no app content
 * beneath it; it only opens the `window` rung and is not itself a Solid exception.
 */
function materialLadder(
  platformOs: string,
  version: string,
  host: MaterialHost,
  nested: boolean,
  windowLevel: boolean,
  glassAllowed: boolean,
  spec: Material | null | undefined,
  options: MaterialModeOptions,
): MaterialMode {
  if (nested || options.terminal) return "opaque";
  if (
    windowLevel &&
    (platformOs === "macos" || platformOs === "windows") &&
    options.declaredWindowBackdrop !== undefined &&
    options.declaredWindowBackdrop !== "none" &&
    options.themeWindowBackdrop !== undefined &&
    options.themeWindowBackdrop !== "none"
  ) {
    return "window";
  }
  if (spec == null) return "opaque";
  if (spec.glass !== undefined && glassAllowed && supportsGlassEffect(platformOs, version)) {
    return "glass";
  }
  switch (platformOs) {
    case "ios":
      return host === "popup" ? "opaque" : "native";
    case "macos":
      return "native";
    case "android":
      return host === "view" && supportsCssFill(platformOs, version) ? "css" : "opaque";
    case "windows":
      return host === "popup" ? "native" : "css";
    case "linux":
    case "web":
      return "css";
    default:
      return "opaque";
  }
}

/**
 * The ladder entry for one stacking layer and the host it draws in. Everything about the layer's
 * window level and glass permission comes from `LAYERS[layer]`. Internal to the theme runtime:
 * callers read `materialMode` (a layer on the run's input tier) or `resolveSurface` (a role in a
 * view or a layer with its own host).
 */
export function layerMaterialMode(
  platformOs: string,
  version: string,
  layer: Layer,
  host: MaterialHost,
  nested: boolean,
  spec: Material | null | undefined,
  options: MaterialModeOptions,
  part?: LayerPart,
): MaterialMode {
  const layerSpec = LAYERS[layer];
  const headerPart = layer === "chrome" && part === "header";
  const glassAllowed = !headerPart && (layerSpec.role === "chrome" || layerSpec.role === "dock");
  return materialLadder(
    platformOs,
    version,
    host,
    nested,
    !headerPart && layerSpec.windowLevel,
    glassAllowed,
    spec,
    options,
  );
}

/**
 * Decide how a material on `place` draws. Everything about the layer's host, window level and
 * glass permission comes from `LAYERS[place]`; `options.touch` picks the touch host (default: the
 * desktop/pointer host). The runtime readers pass the run's tier.
 */
export function materialMode(
  platformOs: string,
  version: string,
  place: Layer,
  nested = false,
  spec: Material | null | undefined = null,
  options: MaterialModeOptions = {},
  part?: LayerPart,
): MaterialMode {
  const layer = LAYERS[place];
  const touch = options.touch ?? false;
  const host = touch ? layer.host.touch : layer.host.desktop;
  return layerMaterialMode(platformOs, version, place, host, nested, spec, options, part);
}

function macosMaterialName(
  layer: Layer,
  touch: boolean,
  part?: LayerPart,
): NonNullable<MacOsBackdrop["material"]> | undefined {
  if (layer === "chrome" || layer === "popover" || layer === "modal") {
    // A touch popover is a modal sheet.
    if (layer === "popover" && touch) return PART_MATERIALS.modal.dialog.macos;
    const parts: Readonly<Partial<Record<LayerPart, PartMaterial>>> = PART_MATERIALS[layer];
    return parts[part ?? LAYER_DEFAULT_PART[layer]]?.macos;
  }
  switch (layer) {
    case "dock":
      return "hudWindow";
    case "toast":
      return "popover";
    case "tooltip":
      return "toolTip";
    case "base":
    case "sticky":
      return undefined;
  }
}

/**
 * The macOS backdrop a layer draws when it goes native (`LAYERS`, 层级与材质), or `null` for a layer
 * without material. A popup window is not the key window, so its backdrop is asked to draw active;
 * a window-level chrome follows the window's own active state. `touch` reads the touch tier's
 * role (a touch `popover` is a modal sheet).
 */
export function macosMaterial(
  layer: Layer,
  host: MaterialHost,
  touch = false,
  part?: LayerPart,
): MacOsBackdrop | null {
  const name = macosMaterialName(layer, touch, part);
  if (name === undefined) return null;
  const header = layer === "chrome" && part === "header";
  const behindWindow = !header && (host === "popup" || layer === "chrome");
  return {
    material: name,
    blending: behindWindow ? "behindWindow" : "withinWindow",
    ...(host === "popup" ? { state: "active" as const } : {}),
  };
}
