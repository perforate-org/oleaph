/**
 * The colours that stay the same under every theme and in both appearances, so they are constants
 * and not theme tokens.
 */
import { alpha } from "./colors";

/**
 * The ground a photo or a video sits on, and the ink drawn over it. Both are fixed across themes
 * and appearances: an image viewer or a caption needs the same near-black ground and white ink in
 * every theme, so they are constants rather than theme tokens. Neither is written into `theme.json`
 * or exposes a Tailwind class; `Plot`'s labels over a dark cell use the page's own `background` in
 * light and `foreground` in dark instead.
 */
export const MEDIA_GROUND = "oklch(0.1869 0.0151 266.766)"; // color: the photo ground, the same under every theme
export const MEDIA_INK = "oklch(1 0 0)"; // color: the ink over a photo, the same under every theme

/**
 * The traffic lights' hues and their ink: macOS's own, the same under every theme — they say which
 * system the window is on, not which theme the app wears. A platform constant, not a theme role:
 * the theme's roles are few and by layer (`docs/theme.md`), never named after a component.
 */
export const windowChrome = {
  /** Close. */
  close: "#FF5F57", // color: macOS's fixed traffic-light hue
  /** Minimise. */
  minimize: "#FEBC2E", // color: macOS's fixed traffic-light hue
  /** Zoom. */
  zoom: "#28C840", // color: macOS's fixed traffic-light hue
  /** The glyph drawn on a disc. */
  ink: alpha("#000000", 0.5), // color: the traffic lights' ink, the same under every theme
  /** The hairline round a disc. */
  edge: alpha("#000000", 0.12), // color: the traffic lights' ink, the same under every theme
} as const;
