// The stacking order of popups, dialogs and toasts, and each layer's material.

import type { JSX, MacOSProps, ViewStyle, WindowsProps } from "nsh";
import { signal } from "nsh";

import { LAYERS, type ResolvedSurface, type SurfaceLayerName } from "./theme";

/** What a base popup host takes for a stacking layer: its popup platform props and its style. */
export interface LayerMaterial {
  readonly popupMacos?: MacOSProps;
  readonly popupWindows?: WindowsProps;
  readonly style: ViewStyle;
}

/**
 * The material of a resolved stacking layer on an `nsh/base` popup box: its popup platform props
 * (`popupMacos` / `popupWindows`) and its material style. The box takes no iOS or Android material,
 * so a touch sheet (a menu's, a select's) draws the role's opaque surface.
 */
export function popupHost(look: ResolvedSurface): LayerMaterial {
  return {
    ...(look.platformProps.macos ? { popupMacos: look.platformProps.macos } : {}),
    ...(look.platformProps.windows ? { popupWindows: look.platformProps.windows } : {}),
    style: { ...look.materialStyle },
  };
}

/**
 * The resolved surface for a content frame inside a base popup (a popover's `PopIn`): the popup
 * host carries the native popup material (`popupHost`), so the inner frame keeps the style and
 * glass nesting without repeating the platform props.
 */
export function popupContentLook(look: ResolvedSurface): ResolvedSurface {
  return { ...look, style: look.materialStyle, platformProps: {} };
}

/** Something drawn in a root layer (such as a toaster). */
type LayerDraw = () => JSX.Element;

interface LayerEntry {
  readonly id: number;
  readonly layer: SurfaceLayerName;
  readonly draw: LayerDraw;
}

let nextLayerId = 0;

// A dialog's modal layer sits above the app root, so an overlay drawn there would fall behind it.
// The newest open dialog root therefore draws the registered layers itself, inside its own layer,
// and the app-root copy stands down while it does.
const openModalRoots = signal<readonly object[]>([]);
const registeredLayers = signal<readonly LayerEntry[]>([]);

/** Tells the open dialog hosts whether this dialog root is presented. */
export function setModalRootOpen(root: object, open: boolean): void {
  const roots = openModalRoots();
  const present = roots.includes(root);
  if (open === present) return;
  openModalRoots.set(open ? [...roots, root] : roots.filter((item) => item !== root));
}

/** Whether `root` is the newest open dialog root, the one that carries the root layers. */
export function isTopModalRoot(root: object): boolean {
  return openModalRoots().at(-1) === root;
}

/** Whether a dialog layer currently covers the app root. */
export function hasModalRoot(): boolean {
  return openModalRoots().length > 0;
}

/** Registers a draw in `layer` (drawn in stacking order at the root); returns the unregister. */
export function registerLayer(layer: SurfaceLayerName, draw: LayerDraw): () => void {
  const entry: LayerEntry = { id: nextLayerId++, layer, draw };
  registeredLayers.set([...registeredLayers(), entry]);
  return () => registeredLayers.set(registeredLayers().filter((item) => item !== entry));
}

/** The registered root layers, drawn in `LAYERS[layer].order` (a toast above an open modal). */
export function Layers() {
  // Read in the JSX expression, not into a local: the body runs once, and a toaster registered
  // after the dialog opened must still draw.
  const ordered = () =>
    registeredLayers().toSorted((a, b) => LAYERS[a.layer].order - LAYERS[b.layer].order);
  return (
    <Each of={ordered()} key={(entry: LayerEntry) => entry.id}>
      {(entry) => entry().draw()}
    </Each>
  );
}
