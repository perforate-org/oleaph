/**
 * The theme module an app has as `lib/ui/theme.ts`: what a theme is written with (`defineTheme`,
 * the spec's types, the L1 axes and seeds) and the runtime reader for colors, shape, metrics,
 * surfaces, feedback, motion and control recipes (`docs/theme.md`). The sections live in
 * `runtime/`. The package's entry (`index.ts`) re-exports from here, so nothing is public in one
 * and missing in the other.
 */

export type {
  AccentChoice,
  AccentSource,
  AnyColorKey,
  Appearance,
  AppTheme,
  ColorExpr,
  ContrastWaiver,
  ControlFaceRole,
  ControlFaceSpec,
  ControlsSpec,
  CoreColorKey,
  MaterialRole,
  CorePalette,
  DeepPartial,
  EasingName,
  EdgeSpec,
  ElevationScale,
  FaceExpr,
  FeedbackSpec,
  FixedColorKey,
  GlassEffectName,
  GradientSpec,
  GradientStop,
  MetricsSpec,
  Mode,
  ModeOrFlat,
  MotionSpec,
  MotionSpringSpec,
  MotionSpringsSpec,
  NshThemeFile,
  RoleSurfaceSpec,
  ShadeExpr,
  ShadowExpr,
  ShadowPart,
  SheenSpec,
  SlotCorner,
  SlotSize,
  SpringRole,
  Steps,
  SurfaceLayer,
  SurfaceRole,
  SurfaceSpec,
  ThemeMeta,
  ThemePatch,
  ThemeSpec,
  ThemeSwitchKind,
  Tiered,
  TieredOrFlat,
  TimingSpec,
  TokensSpec,
  ToneColorKey,
  TrackSpec,
  TypeRole,
  TypographyMetric,
  WindowBackdrop,
  WindowContentSpec,
  WindowSpec,
} from "./spec";
export { defineTheme } from "./schema";

export { chooseSystemAccent, withSystemAccent } from "./accent";

export { parseCssColorToRgba, resolveTransitionShader, type Vec4 } from "./effects";

/** L1 axes. `defineTheme` expands them and does not store them on `ThemeSpec`. */
export type {
  ParadigmBorder,
  ParadigmBorderContrast,
  ParadigmBounce,
  ParadigmCorner,
  ParadigmInteraction,
  ParadigmPatch,
  ParadigmShadow,
  ParadigmSize,
  ParadigmSpeed,
  ThemeParadigm,
} from "./paradigm";
export { expandParadigm } from "./paradigm";
/** The knobs a sparse patch turns instead of restating its L2 fields. */
export type { ThemeSeeds } from "./seeds";
export {
  GLASS_EDGE,
  materialOf,
  materials,
  resolveMaterialIntensity,
  type Material,
  type MaterialName,
  type MaterialOverride,
} from "./materials";

export {
  LAYERS,
  PART_MATERIALS,
  type ChromePart,
  type Layer,
  type LayerPart,
  type LayerSpec,
  type ModalPart,
  type PopoverPart,
} from "./runtime/layers";

export {
  activeSpec,
  activeTheme,
  currentTheme,
  declareWindowBackdrop,
  isDark,
  materialIntensity,
  selectTheme,
  setMaterialIntensity,
  terminal,
  TERMINAL_COLUMN,
  TERMINAL_GAP,
  TERMINAL_ROW,
  tier,
  windowBackdrop,
} from "./runtime/state";

export {
  alpha,
  chart,
  colors,
  identityColor,
  pairedInk,
  resolveColor,
  tints,
  type Tone,
  toneColor,
  toneTint,
} from "./runtime/colors";

export {
  buttonCorner,
  CAPSULE_RADIUS,
  controlHeight,
  cornerCurve,
  font,
  header,
  hitTarget,
  iconSize,
  metrics,
  rounded,
  shape,
  stroke,
} from "./runtime/metrics";

export {
  EDGE_WIDTH,
  compileSurfaceLayer,
  contentHeaderSurface,
  controlFace,
  faceColor,
  fillStyle,
  fullscreenModalSurface,
  insetEdge,
  layerHost,
  layerRole,
  materialMode,
  type MaterialHost,
  type MaterialMode,
  outerEdge,
  type PlatformMaterialProps,
  type ResolvedControlFace,
  type ResolvedFace,
  type ResolvedSurface,
  resolveFaceExpr,
  resolveSurface,
  type SurfaceLayerName,
  type SurfaceRequest,
  surfaceBorderBottom,
  surfaceBorderWidth,
  surfaceHasEdgeLine,
  type ViewSurfaceRole,
  windowContentSurface,
  type WindowContentSurfaceOptions,
} from "./runtime/surfaces";

export { animate, follow, motion, type Timing } from "./runtime/motion";

export { MEDIA_GROUND, MEDIA_INK, windowChrome } from "./runtime/fixed-colors";

export {
  feedback,
  HALO_ALPHA,
  press,
  RING_SEPARATOR,
  type FocusRingOptions,
  type FocusRingValues,
} from "./runtime/feedback";

export {
  control,
  type ResolvedChoiceEdge,
  type ResolvedControlMap,
  type ResolvedEdge,
  type ResolvedSwitchEdge,
} from "./runtime/controls";
