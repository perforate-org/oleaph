/**
 * NSH Gallery: the default build-time theme and complete `base` spec that all other themes
 * inherit sparsely from (`docs/theme.md`).
 */
import { GLASS_EDGE } from "./materials";
import { defineTheme } from "./schema";

// The official gallery's neutral `on` ground (light `#dbdce0`, dark `#4b4f57`): what it draws
// under a chosen tool, and here under a pressed button and a list's chosen row.
const ON = {
  light: "oklch(0.89487 0.00554 274.959)",
  dark: "oklch(0.42689 0.01421 264.414)",
};

export const base = defineTheme({
  id: "nsh-gallery",
  label: "NSH Gallery",
  accent: "theme",
  tokens: {
    radius: {
      control: 8,
      container: 12,
      modal: 14,
      curve: "continuous",
    },
    fixed: {
      scrim: "oklch(0 0 0 / 0.45)",
    },
    light: {
      background: "oklch(0.97399 0.00397 286.326)",
      card: "oklch(1 0 0)",
      popover: "oklch(0.97997 0.00397 286.326)",
      muted: "oklch(0.95222 0.00415 271.369)",
      foreground: "oklch(0.18636 0.01318 264.182)",
      "muted-foreground": "oklch(0.49859 0.01219 261.766)",
      primary: "oklch(0.84755 0.18012 124.318)",
      "primary-foreground": "oklch(0.19339 0.0197 121.819)",
      "primary-ink": "oklch(0.536 0.15368 133.676)",
      secondary: "oklch(0.96724 0.00414 271.369)",
      accent: "oklch(0.93609 0.00346 247.86)",
      border: "oklch(0.84192 0.00298 264.54)",
      line: "oklch(0.89 0.00403 286.32)",
      input: "oklch(0.81386 0.003 264.54)",
      ring: "oklch(0.7307 0.01549 264.473)",
      info: "oklch(0.53418 0.17531 266.181)",
      success: "oklch(0.56078 0.1232 159.355)",
      warning: "oklch(0.5909 0.13245 65.117)",
      destructive: "oklch(0.58301 0.18974 19.874)",
    },
    dark: {
      background: "oklch(0.21297 0.01273 264.257)",
      card: "oklch(0.25145 0.01219 264.328)",
      popover: "oklch(0.25145 0.01219 264.328)",
      muted: "oklch(0.29661 0.01168 264.381)",
      foreground: "oklch(0.95193 0.00289 264.542)",
      "muted-foreground": "oklch(0.69819 0.01118 261.782)",
      primary: "oklch(0.88837 0.16324 123.959)",
      "primary-foreground": "oklch(0.19339 0.0197 121.819)",
      secondary: "oklch(0.32935 0.01092 271.072)",
      accent: "oklch(0.32053 0.01145 264.401)",
      border: "oklch(0.32447 0.01141 264.404)",
      // Quieter than the card's frame (`border`) as in light, inside the divider band (1.21:1 on a card).
      line: "oklch(0.31 0.01156 264.391)",
      input: "oklch(0.3556 0.01115 264.424)",
      ring: "oklch(0.49837 0.01905 262.684)",
      info: "oklch(0.7377 0.13479 263.817)",
      success: "oklch(0.77932 0.14805 162.141)",
      warning: "oklch(0.82449 0.14865 73.346)",
      destructive: "oklch(0.70034 0.19197 18.007)",
    },
    tintAlpha: { light: 0.1, dark: 0.16 },
    tints: {
      light: {
        primary: "color-mix(in srgb, {primary} 22%, transparent)",
        warning: "color-mix(in srgb, {warning} 11%, transparent)",
      },
      dark: {
        primary: "color-mix(in srgb, {primary} 14%, transparent)",
      },
    },
  },
  metrics: {
    height: {
      pointer: { sm: 24, md: 28, lg: 32 },
      touch: { sm: 32, md: 40, lg: 48 },
    },
    icon: {
      pointer: { sm: 12, md: 16, lg: 20 },
      touch: { sm: 16, md: 20, lg: 24 },
    },
    density: {
      pointer: { pad: 12, gap: 12 },
      touch: { pad: 12, gap: 12 },
    },
    control: {
      pointer: { padding: 8, gap: 8 },
      touch: { padding: 8, gap: 8 },
    },
    item: {
      pointer: { inset: 4, pad: 8, bleed: 4 },
      touch: { inset: 8, pad: 8, bleed: 8 },
    },
    hit: { pointer: 0, touch: 44 },
    stroke: { hairline: 1, control: 1 },
    typography: {
      micro: { fontWeight: 400, letterSpacing: 0 },
      caption: { fontWeight: 400, letterSpacing: 0 },
      detail: { fontWeight: 400, letterSpacing: 0 },
      body: { fontWeight: 400, letterSpacing: 0 },
      label: { fontWeight: 500, letterSpacing: 0 },
      title: { fontWeight: 600, letterSpacing: 0 },
      headline: { fontWeight: 600, letterSpacing: 0 },
      display: { fontWeight: 600, letterSpacing: 0 },
    },
  },
  elevation: {
    light: {
      sm: "0 1px 0 oklch(0.1686 0.02256 263.693 / 0.05)",
      md: "0 1px 0 oklch(0.1686 0.02256 263.693 / 0.04)",
      lg: "0 1px 0 oklch(0.1686 0.02256 263.693 / 0.04), 0 12px 28px -10px oklch(0.1686 0.02256 263.693 / 0.22)",
      xl: "0 1px 0 oklch(0.1686 0.02256 263.693 / 0.04), 0 12px 28px -10px oklch(0.1686 0.02256 263.693 / 0.22)",
      inset: "inset 0 1px 1px oklch(0.1686 0.02256 263.693 / 0.06)",
      edgeSurface: "inset 0 1px 0 oklch(1 0 0), inset 0 2px 0 oklch(1 0 0 / 0.6)",
      // The official finish (a lit top line, a shaded bottom line, a 1-point drop), each a share of
      // primary's own lightness: a fixed white or a fixed step is faint on the lime and glares on a
      // blue or a red accent.
      edgeAccent:
        "inset 0 1px 0 oklch(from {primary} calc(l * 1.094) calc(c * 0.496) h), inset 0 -1px 0 oklch(from {primary} calc(l * 0.9448) calc(c * 0.96) h), 0 1px 0 oklch(from {primary} calc(l * 0.5045) calc(c * 0.625) h / 0.14)",
    },
    dark: {
      sm: "0 1px 1px oklch(0 0 0 / 0.12)",
      md: "0 1px 0 oklch(0 0 0 / 0.35)",
      lg: "0 1px 0 oklch(0 0 0 / 0.4), 0 16px 32px -10px oklch(0 0 0 / 0.6)",
      xl: "0 1px 0 oklch(0 0 0 / 0.4), 0 16px 32px -10px oklch(0 0 0 / 0.6)",
      inset: "inset 0 1px 1px oklch(0 0 0 / 0.2)",
      edgeSurface: "inset 0 1px 1px oklch(1 0 0 / 0.08)",
      edgeAccent:
        "inset 0 1px 0 oklch(from {primary} calc(l * 1.0644) calc(c * 0.476) h), inset 0 -1px 0 oklch(from {primary} calc(l * 0.9078) calc(c * 0.932) h), 0 1px 0 oklch(0 0 0 / 0.35)",
    },
  },
  surfaces: {
    card: {
      background: "card",
      foreground: "foreground",
      border: "border",
      shadow: "md",
    },
    chrome: {
      foreground: "foreground",
      shadow: null,
      light: {
        background: "oklch(0.94619 0.00416 271.368)",
        border: "oklch(0.90146 0.00405 286.318)",
        borderBottom: "line",
      },
      dark: {
        background: "oklch(0.18636 0.01318 264.182)",
        border: "oklch(0.27221 0.01194 264.355)",
        borderBottom: "line",
      },
    },
    inset: {
      light: { background: "oklch(0.96124 0.00414 271.369)" },
      dark: { background: "oklch(0.23027 0.01247 264.293)" },
      foreground: "foreground",
      border: "border",
      shadow: "inset",
    },
    overlay: {
      background: "popover",
      foreground: "foreground",
      border: "border",
      shadow: "lg",
    },
    modal: {
      background: "card",
      foreground: "foreground",
      border: "border",
      shadow: "xl",
    },
    hint: {
      background: "card",
      foreground: "foreground",
      border: "border",
      shadow: "lg",
    },
    dock: {
      foreground: "foreground",
      border: "border",
      shadow: ["edgeSurface", "sm"],
      material: "glass-regular",
      light: { background: "popover", border: GLASS_EDGE.light },
      dark: { background: "card", border: GLASS_EDGE.dark },
    },
  },
  feedback: {
    hover: {
      overlay: 0,
      fill: { color: "foreground", alpha: 0.05 },
      faceOpacity: 0.94,
      primary: { face: "none" },
      destructiveTint: 0.16,
      grow: 1.1,
      surface: {
        foreground: "foreground",
        shadow: ["edgeSurface", "sm"],
        light: { background: "popover", border: "border" },
        dark: { background: "input", border: { color: "foreground", alpha: 0.1 } },
      },
    },
    press: {
      scale: 0.97,
      compactScale: 0.9,
      translateX: 0,
      translateY: 0,
      stretch: 0,
      follow: 0,
      overlay: 0,
      tint: 0.1,
      destructiveTint: 0.22,
      surface: {
        foreground: "foreground",
        shadow: "inset",
        light: { background: "muted", border: "input" },
        dark: { background: "line", border: { color: "foreground", alpha: 0.1 } },
      },
      primary: { opacity: 0.88 },
    },
    focus: {
      style: "halo",
      width: 3,
      offset: 0,
      innerColor: "card",
    },
    disabled: {
      contentOpacity: 0.5,
      triggerOpacity: 0.35,
      replaceFace: false,
      surface: {
        background: "secondary",
        foreground: "foreground",
        shadow: ["edgeSurface", "sm"],
        light: { border: "border" },
        dark: { border: "border" },
      },
    },
    passive: {
      restOpacity: 0.5,
      pressedOpacity: 0.7,
      valueOpacity: 0.6,
    },
  },
  motion: {
    springs: { snappy: { stiffness: 420, damping: 34, mass: 1 } },
    instant: { duration: 120, easing: "out-cubic" },
    fast: { duration: 180, easing: "out-cubic" },
    base: { duration: 240, easing: "out-cubic" },
    slow: { duration: 360, easing: "out-cubic" },
    slower: { duration: 500, easing: "out-cubic" },
    presets: {
      popoverEnter: { fromScale: 0.96, fromY: 0, timing: "fast" },
      dialogEnter: { fromScale: 0.96, fromY: 0, timing: "base" },
      indicatorGlide: { timing: "fast" },
      spin: { duration: 800, easing: "linear" },
      pulse: { duration: 2000, easing: "in-out-cubic" },
      sweep: { duration: 800, easing: "in-out-cubic" },
      shake: { duration: 400, easing: "out-cubic" },
      themeSwitch: { kind: "fade", duration: 200 },
    },
  },
  controls: {
    face: {
      raised: {
        background: "secondary",
        foreground: "foreground",
        shadow: ["edgeSurface", "sm"],
        light: { border: "border" },
        // A light line, where the official finish has a black one with a light ring inside it: on a dark
        // page the black goes unseen, and the button looks 2 points shorter than the ones beside it.
        dark: { border: { color: "foreground", alpha: 0.1 } },
      },
      primary: {
        background: "primary",
        foreground: "primary-foreground",
        shadow: "edgeAccent",
        // The lime role itself, flat, in a rim a share darker than primary.
        light: {
          border: "oklch(from {primary} calc(l * 0.861) calc(c * 0.975) calc(h + 1.749))",
        },
        dark: {
          border: "oklch(from {primary} calc(l * 0.9343) calc(c * 1.006) calc(h + 0.628))",
        },
      },
    },
    button: {
      corner: { sm: "control", md: "control", lg: "control" },
      // The chosen ground is the gallery's neutral `on` (light `#dbdce0`, dark `#4b4f57`), not the
      // citrus: the accent stays the warning's and the filled button's.
      pressed: {
        face: ON,
        ink: "foreground",
      },
      // The gallery's tinted chip: the accent at a wash and an edge over it.
      tinted: {
        face: { color: "primary", alpha: 0.12 },
        edge: { color: "primary-line", alpha: 0.45 },
      },
      // The gallery's raised finish: a light fill in an edge, lit at the top, with a line of shadow.
      secondary: { face: { face: "raised" }, hover: "none", press: "none" },
      // A flat light fill inside the edge: `secondary` is the raised face, with its shadow.
      outline: {
        face: { light: "card", dark: { color: "input", alpha: 0.3 } },
        edge: { light: "border", dark: { color: "foreground", alpha: 0.18 } },
        hover: { light: "muted", dark: { color: "input", alpha: 0.5 } },
        press: { light: "accent", dark: { color: "input", alpha: 0.7 } },
        shade: "none",
      },
      destructive: { edge: { color: "destructive", alpha: 0.32 } },
      shade: { face: "raised" },
    },
    badge: { corner: "control", field: { corner: "control", face: "muted", edge: "none" } },
    field: {
      trigger: "field",
      // The official gallery's input: the page's ground in light, a wash of its own edge in dark.
      face: { light: "background", dark: { color: "input", alpha: 0.3 } },
      // A faint neutral wash of the ink, a step from the default's fill; hover deepens.
      soft: {
        face: {
          light: { color: "foreground", alpha: 0.09 },
          dark: { color: "foreground", alpha: 0.08 },
        },
        hover: {
          light: { color: "foreground", alpha: 0.12 },
          dark: { color: "foreground", alpha: 0.12 },
        },
      },
      hover: {
        face: "none",
        edge: {
          light: "oklch(0.69542 0.00939 264.505)",
          dark: "oklch(0.54061 0.01194 261.771)",
        },
      },
      shade: "none",
      edge: { sides: true, color: "input", bottom: "input" },
      focus: { line: false, width: 3, color: "primary-line", shape: "edge", face: "none" },
    },
    choice: {
      size: { pointer: 16, touch: 22 },
      box: { pointer: 16, touch: 20 },
      corner: { pointer: 5, touch: 7 },
      cell: "control",
      face: { light: "card", dark: { color: "input", alpha: 0.3 } },
      shade: "inset",
      edge: {
        width: 1,
        color: { light: "input", dark: { color: "foreground", alpha: 0.2 } },
        disabled: { light: "input", dark: { color: "foreground", alpha: 0.4 } },
      },
      checked: { face: { face: "primary" } },
      radio: { checked: { face: { face: "primary" } } },
    },
    // The ring a 16 / 22 ring leaves round its 6 / 8 dot.
    dot: { inset: { pointer: 5, touch: 7 } },
    switch: {
      corner: "full",
      size: { pointer: [36, 20], touch: [44, 24] },
      trackOffFace: { surface: "inset" },
      trackOffShade: "inset",
      small: {
        size: { pointer: [28, 16], touch: [36, 20] },
        thumb: { pointer: 12, touch: 16 },
      },
      edge: { off: 1, on: 1, color: "border" },
      thumb: {
        corner: "full",
        size: { pointer: 16, touch: 20 },
        on: "same",
        press: { pointer: 18, touch: 22 },
        face: {
          light: "oklch(1 0 0)",
          dark: "oklch(0.92199 0.00419 271.367)",
        },
        gradient: {
          light: "linear-gradient(180deg, oklch(1 0 0) 0%, {secondary} 100%)",
          dark: "linear-gradient(180deg, {foreground} 0%, oklch(0.88185 0.00589 264.53) 100%)",
        },
        edge: {
          light: "input",
          dark: "oklch(0.8324 0.00597 264.528)",
        },
        shadow: "sm",
        checked: {
          face: {
            light: "oklch(1 0 0)",
            dark: "oklch(1 0 0)",
          },
          // The checked rim follows primary.
          edge: {
            light: "oklch(from {primary} calc(l * 0.8507) calc(c * 0.873) calc(h + 0.458))",
            dark: "oklch(from {primary} calc(l * 0.8101) calc(c * 0.969) calc(h + 1.497))",
          },
          gradient: null,
        },
      },
    },
    track: {
      face: {
        light: "oklch(0.93714 0.00417 271.368)",
        dark: "oklch(0.33232 0.01134 264.409)",
      },
      shade: "inset",
      edge: { color: "border", width: 1 },
      corner: "full",
    },
    // The official gallery's finish.fill: the citrus run's gradient, its edge and its inner highlight.
    fill: {
      // The fill gradient, its edge and its highlight follow primary.
      gradient: {
        light:
          "linear-gradient(180deg, oklch(from {primary} calc(l * 0.9495) calc(c * 1.008) calc(h + 1.743)) 0%, oklch(from {primary} calc(l * 0.8858) calc(c * 1.025) calc(h + 2.476)) 100%)",
        dark: "linear-gradient(180deg, oklch(from {primary} calc(l * 0.9945) calc(c * 0.976) calc(h - 0.022)) 0%, oklch(from {primary} calc(l * 0.9453) calc(c * 1.009) calc(h + 0.178)) 100%)",
      },
      edge: {
        light: "oklch(from {primary} calc(l * 0.861) calc(c * 0.975) calc(h + 1.749))",
        dark: "oklch(from {primary} calc(l * 0.8101) calc(c * 0.969) calc(h + 1.497))",
      },
      highlight: {
        light: "inset 0 1px 0 oklch(from {primary} calc(l * 1.0138) calc(c * 0.763) h)",
        dark: "inset 0 1px 0 oklch(from {primary} calc(l * 1.0304) calc(c * 0.71) h)",
      },
    },
    slider: {
      height: { pointer: 6, touch: 8 },
      band: { pointer: 20, touch: 32 },
      thumb: {
        corner: "full",
        size: { pointer: 14, touch: 20 },
        dragging: { pointer: 16, touch: 32 },
        face: {
          light: "oklch(1 0 0)",
          dark: "oklch(0.92199 0.00419 271.367)",
        },
        gradient: {
          light: "linear-gradient(180deg, oklch(1 0 0) 0%, {secondary} 100%)",
          dark: "linear-gradient(180deg, {foreground} 0%, oklch(0.88185 0.00589 264.53) 100%)",
        },
        edge: {
          light: "input",
          dark: "oklch(0.8324 0.00597 264.528)",
        },
        shadow: "sm",
      },
    },
    progress: {
      height: 6,
      thinHeight: 4,
      sweep: "single",
    },
    scrollbar: { thickness: { pointer: 6, touch: 3 } },
    spinner: { trackOpacity: 0.25, shape: "ring" },
    popup: { corner: "container" },
    list: {
      item: {
        // Every wash a persistent list paints is a neutral foreground state layer, so hover,
        // highlight and selection move in one direction on any ground (light darker, dark lighter).
        // A chosen row is told from the one under the pointer by its check
        // (`ListboxItemIndicator`), as shadcn's and WinUI's lists do, and an app that wants a
        // coloured selection sets it on the row. No edge: a rim on a row inside a list reads as a
        // stray frame (a departure from the official gallery, which tints both and rims them in
        // the brand ink).
        // Hover and the keys' transient highlight share one wash; the chosen row is a step above
        // them, and stays a step above under the pointer.
        highlight: { color: "foreground", alpha: 0.04 },
        selected: { color: "foreground", alpha: 0.08 },
        selectedHover: { color: "foreground", alpha: 0.1 },
        hover: { color: "foreground", alpha: 0.04 },
        selectedMark: "check",
        rowHeight: {
          pointer: { title: 32, detail: 40 },
          touch: { title: 44, detail: 52 },
        },
      },
      // Popup option rows keep the official brand tint, without its rim.
      option: {
        highlight: { tint: "primary" },
        selected: { color: "foreground", alpha: 0.04 },
      },
    },
    // The official gallery's flat strip: a bare capsule track and a borderless pill on it. The
    // track takes the closest role to its `#e9eaed` / `#33363c` (a hair lighter and a hair darker).
    tabs: {
      track: {
        face: { light: "accent", dark: "secondary" },
        edge: { color: "none", width: 1 },
        corner: "full",
        shade: "none",
      },
      // The pill is the page's white (light) and the page's own ground (dark). Its edge is the
      // face's own colour, so the pill keeps its size and reads as no edge at all; the smallest
      // drop separates it from the track.
      indicator: {
        foreground: "foreground",
        shadow: "sm",
        light: {
          background: "card",
          border: "card",
        },
        dark: {
          background: "background",
          border: "background",
        },
      },
    },
    toolbar: {
      track: {
        face: { surface: "inset" },
        edge: { color: "line", width: 1 },
        corner: "control",
        shade: "none",
      },
    },
    well: { edge: "border" },
  },
  meta: {
    overview:
      "NSH Gallery: graphite dark and paper light surfaces with a lime primary (`#b4e04a` in light, `#c4ec6a` in dark) on dark ink, plus a deeper lime `primary-ink` for text, icons and indicators in light, continuous squircle corners, ease-out timing motion, and layered surface finishes.",
    elevationNote:
      "Tactile layered elevation: inner top-edge highlights (`inset`), 1px hairline borders, contact + cast drop shadows (`card`, `overlay`, `modal`, `hint`), and translucent glass (`dock`).",
    dos: [
      "Use `primary` / `primary-foreground` for primary fills and `primary-ink` for lime text, icons, indicators and edges; keep the lime accent for primary actions and active runs.",
      "Use `inset` wells inside cards and `raised` surfaces for controls sitting on cards, paired with continuous squircle corners.",
      "Apply tactile press feedback (`feedback.press.scale: 0.97`, compact 0.95, over 180ms `soft-settle`).",
      "Give a chosen control the neutral `on` ground (`#dbdce0` in light, `#4b4f57` in dark) with the text's ink, as the official gallery draws a selected tool; the lime belongs to a primary action.",
    ],
    donts: [
      "Do not flatten shadows or remove inner highlights on `card`, `raised`, or `inset` surfaces, or the `tabs.indicator` pill's soft drop.",
    ],
    contrastWaivers: [
      {
        fg: "field.edge",
        bg: "background",
        source:
          "NSH Gallery quiet hairline: the `input` edge is the gallery's own look; the control fill does not separate from this ground, so the edge stays below 3:1",
      },
      {
        fg: "choice.edge",
        bg: "card",
        source:
          "NSH Gallery quiet hairline: the `input` edge is the gallery's own look; the control fill does not separate from this ground, so the edge stays below 3:1",
      },
      {
        fg: "ring",
        bg: "background",
        source:
          "NSH Gallery quiet hairline: the `input` edge and `ring` tone are the gallery's own decorative look, not a sole boundary or indicator",
      },
      {
        fg: "ring",
        bg: "card",
        source:
          "NSH Gallery quiet hairline: the `input` edge and `ring` tone are the gallery's own decorative look, not a sole boundary or indicator",
      },
      {
        fg: "ring",
        bg: "popover",
        source:
          "NSH Gallery quiet hairline: the `input` edge and `ring` tone are the gallery's own decorative look, not a sole boundary or indicator",
      },
    ],
  },
}).spec;

// NSH Gallery takes the guide's press depth and timing; the shared base keeps the previous press
// defaults so flat, spring and platform themes inherit no change.
export const nshGallery = defineTheme({
  ...base,
  feedback: {
    ...base.feedback,
    press: { ...base.feedback.press, compactScale: 0.95 },
  },
  motion: {
    ...base.motion,
    presets: {
      ...base.motion.presets,
      press: { timing: { duration: 180, easing: "soft-settle" } },
    },
  },
});

export default nshGallery;
