/**
 * L1 theme paradigm: eight orthogonal semantic axes expanded into a sparse L2 patch.
 *
 * Pure TypeScript. This module does not import `nsh`, so build scripts and unit tests can load it.
 * Durations and hit targets stay inside `scripts/theme/invariants.ts`.
 */
import { mergeSpec } from "./merge-spec";
import type { EasingName, ElevationScale, SlotCorner, ThemePatch, TimingSpec } from "./spec";

/** Corner family for controls and containers, on five levels. */
export type ParadigmCorner = "none" | "sm" | "md" | "lg" | "full";

/** Pointer and touch spacing, on the 4px grid. */
export type ParadigmSize = "sm" | "md" | "lg";

/** Motion tempo: timing scale, easing and the theme-switch transition. */
export type ParadigmSpeed = "off" | "fast" | "normal" | "slow";

/**
 * Spring damping, press deformation and popup entry: `none` is the plain base without springs or
 * press deformation, `low` is nearly critical (zeta = 38 / 40.99 ≈ 0.93), and `high` overshoots a
 * little (zeta = 30 / 40.99 ≈ 0.73).
 */
export type ParadigmBounce = "none" | "low" | "high";

/** Shadow depth: none, or one of three increasing elevation scales. */
export type ParadigmShadow = "none" | "sm" | "md" | "lg";

/** Edge weight. */
export type ParadigmBorder = "thin" | "regular";

/** Edge visibility: quiet translucent edges or solid borders. */
export type ParadigmBorderContrast = "low" | "high";

/** How a control answers hover, press, and focus. */
export type ParadigmInteraction = "tint" | "underline" | "lift" | "ring";

/** Optional semantic axes. An omitted axis leaves the base theme's L2 fields alone. */
export interface ThemeParadigm {
  /** Corner family. `"full"` capsules controls and keeps container radii. */
  readonly corner?: ParadigmCorner;
  /** Pointer and touch metrics. Touch stays at least as large as pointer. */
  readonly size?: ParadigmSize;
  /** Timing scale, easing and `motion.presets.themeSwitch`. */
  readonly speed?: ParadigmSpeed;
  /**
   * Spring damping, press deformation and popup entry. Laid before `interaction`, so an explicit
   * interaction (or an L2 field) wins the press treatment; composes with `speed`, which owns only
   * timing.
   */
  readonly bounce?: ParadigmBounce;
  /** Shadow depth, never a material. */
  readonly shadow?: ParadigmShadow;
  /** Edge weight. */
  readonly border?: ParadigmBorder;
  /** Edge visibility; composes with `border`, which owns only width. */
  readonly borderContrast?: ParadigmBorderContrast;
  /** Hover, press, and focus treatment. */
  readonly interaction?: ParadigmInteraction;
}

/**
 * Sparse L2 fields a paradigm expands into.
 * A `ThemePatch` also carries `id`, `label`, and `extends`; those stay on the `defineTheme` call.
 */
export type ParadigmPatch = Omit<ThemePatch, "id" | "label" | "extends" | "paradigm" | "meta">;

const timing = (duration: number, easing: EasingName): TimingSpec => ({ duration, easing });

const veil = (alpha: number) => ({ color: "border" as const, alpha });

const flatElevation = (): ElevationScale => ({
  sm: null,
  md: null,
  lg: null,
  xl: null,
  inset: null,
  edgeSurface: null,
  edgeAccent: null,
});

const smLight: ElevationScale = {
  sm: "0 1px 2px oklch(0 0 0 / 0.05)",
  md: "0 2px 6px oklch(0 0 0 / 0.07)",
  lg: "0 6px 16px oklch(0 0 0 / 0.09)",
  xl: "0 10px 24px oklch(0 0 0 / 0.11)",
  inset: "inset 0 1px 2px oklch(0 0 0 / 0.05)",
  edgeSurface: null,
  edgeAccent: null,
};

const smDark: ElevationScale = {
  sm: "0 1px 2px oklch(0 0 0 / 0.26)",
  md: "0 2px 6px oklch(0 0 0 / 0.32)",
  lg: "0 6px 16px oklch(0 0 0 / 0.38)",
  xl: "0 10px 24px oklch(0 0 0 / 0.44)",
  inset: "inset 0 1px 2px oklch(0 0 0 / 0.32)",
  edgeSurface: null,
  edgeAccent: null,
};

const softLight: ElevationScale = {
  sm: "0 1px 2px oklch(0 0 0 / 0.06)",
  md: "0 4px 12px oklch(0 0 0 / 0.08)",
  lg: "0 12px 28px oklch(0 0 0 / 0.12)",
  xl: "0 20px 48px oklch(0 0 0 / 0.16)",
  inset: "inset 0 1px 2px oklch(0 0 0 / 0.05)",
  edgeSurface: "0 0 0 1px oklch(0 0 0 / 0.06)",
  edgeAccent: null,
};

const softDark: ElevationScale = {
  sm: "0 1px 2px oklch(0 0 0 / 0.28)",
  md: "0 4px 12px oklch(0 0 0 / 0.36)",
  lg: "0 12px 28px oklch(0 0 0 / 0.46)",
  xl: "0 20px 48px oklch(0 0 0 / 0.56)",
  inset: "inset 0 1px 2px oklch(0 0 0 / 0.35)",
  edgeSurface: "0 0 0 1px oklch(1 0 0 / 0.08)",
  edgeAccent: null,
};

const strongLight: ElevationScale = {
  sm: "0 1px 4px oklch(0 0 0 / 0.08)",
  md: "0 6px 16px oklch(0 0 0 / 0.12)",
  lg: "0 16px 36px oklch(0 0 0 / 0.16)",
  xl: "0 28px 64px oklch(0 0 0 / 0.22)",
  inset: "inset 0 2px 4px oklch(0 0 0 / 0.08)",
  edgeSurface: "0 0 0 1px oklch(0 0 0 / 0.1)",
  edgeAccent: null,
};

const strongDark: ElevationScale = {
  sm: "0 1px 4px oklch(0 0 0 / 0.34)",
  md: "0 6px 16px oklch(0 0 0 / 0.44)",
  lg: "0 16px 36px oklch(0 0 0 / 0.56)",
  xl: "0 28px 64px oklch(0 0 0 / 0.68)",
  inset: "inset 0 2px 4px oklch(0 0 0 / 0.42)",
  edgeSurface: "0 0 0 1px oklch(1 0 0 / 0.12)",
  edgeAccent: null,
};

function shadowPatch(shadow: ParadigmShadow): ParadigmPatch {
  if (shadow === "none") {
    const clear = {
      shadow: null,
      gradient: null,
      border: "border" as const,
    };
    return {
      elevation: { light: flatElevation(), dark: flatElevation() },
      controls: {
        face: {
          raised: {
            ...clear,
            background: "secondary",
            light: {
              background: "secondary",
              border: "border",
              borderTop: "border",
              borderBottom: "border",
              shadow: null,
            },
            dark: {
              background: "secondary",
              border: "border",
              borderTop: "border",
              borderBottom: "border",
              shadow: null,
            },
          },
        },
        tabs: {
          indicator: {
            ...clear,
            light: { background: "card", border: "border", shadow: null },
            dark: { background: "card", border: "border", shadow: null },
          },
        },
      },
      surfaces: {
        card: { ...clear, background: "card" },
        overlay: { ...clear, background: "popover" },
        modal: { ...clear, background: "card" },
      },
    };
  }
  if (shadow === "sm") {
    return {
      elevation: { light: smLight, dark: smDark },
      surfaces: {
        card: { border: "border", shadow: "sm" },
        overlay: { border: "border", shadow: "md" },
        modal: { border: "border", shadow: "lg" },
      },
      controls: {
        face: { raised: { border: "border", shadow: "sm" } },
        tabs: { indicator: { border: "border", shadow: "sm" } },
      },
    };
  }
  if (shadow === "md") {
    return {
      elevation: { light: softLight, dark: softDark },
      surfaces: {
        card: { shadow: "md" },
        overlay: { shadow: "lg" },
        modal: { shadow: "xl" },
      },
      controls: { face: { raised: { shadow: "md" } } },
    };
  }
  return {
    elevation: { light: strongLight, dark: strongDark },
    controls: { face: { raised: { shadow: "md" } }, tabs: { indicator: { shadow: "md" } } },
    surfaces: {
      card: { shadow: "lg" },
      overlay: { shadow: "xl" },
      modal: { shadow: "xl" },
    },
  };
}

/**
 * The physical base of one feel: spring damping, press deformation and the entry of popovers and
 * dialogs. Applied after `speed` and before `interaction`, so an explicit interaction wins the press.
 */
function bouncePatch(bounce: ParadigmBounce): ParadigmPatch {
  if (bounce === "high") {
    // zeta = 30 / 40.99 ≈ 0.73: a droplet that overshoots a little.
    return {
      feedback: { press: { scale: 0.98, compactScale: 0.96, stretch: 0.12 } },
      motion: {
        spring: { stiffness: 420, damping: 30, mass: 1 },
        presets: {
          popoverEnter: {
            fromScale: 0.94,
            fromY: 0,
            fromBlur: 4,
            spring: true,
          },
          dialogEnter: { fromScale: 0.94, fromY: 0, fromBlur: 4, spring: true },
          indicatorGlide: { spring: true },
        },
      },
    };
  }
  if (bounce === "low") {
    // zeta = 38 / 40.99 ≈ 0.93: nearly critical, smooth.
    const smooth = { stiffness: 420, damping: 38, mass: 1 };
    return {
      feedback: { press: { scale: 0.97, compactScale: 0.95, stretch: 0, overlay: 0.08 } },
      motion: {
        spring: smooth,
        springs: { snappy: null, smooth, bouncy: null },
        presets: {
          popoverEnter: {
            fromScale: 0.96,
            fromY: 0,
            fromBlur: 0,
            spring: "smooth",
          },
          dialogEnter: {
            fromScale: 0.96,
            fromY: 0,
            fromBlur: 0,
            spring: "smooth",
          },
          indicatorGlide: { spring: "smooth" },
          press: { spring: false },
          reveal: { spring: false },
        },
      },
    };
  }
  // `none`: the plain base — no springs and no press deformation.
  return {
    feedback: { press: { scale: 0.97, compactScale: 0.95, stretch: 0 } },
    motion: {
      spring: null,
      springs: { snappy: null, smooth: null, bouncy: null },
      presets: {
        press: { timing: timing(180, "soft-settle"), spring: false },
        popoverEnter: {
          fromScale: 0.96,
          fromY: 0,
          fromBlur: 0,
          timing: "fast",
          spring: false,
        },
        dialogEnter: {
          fromScale: 0.96,
          fromY: 0,
          fromBlur: 0,
          timing: "fast",
          spring: false,
        },
        indicatorGlide: { spring: false },
        reveal: { spring: false },
      },
    },
  };
}

function radii(control: number, container: number, modal: number) {
  return { control, container, modal };
}

function corners(corner: SlotCorner): NonNullable<ParadigmPatch["controls"]> {
  return {
    button: { corner: { sm: corner, md: corner, lg: corner } },
    badge: { corner, field: { corner } },
    tabs: { track: { corner } },
  };
}

function cornerPatch(corner: ParadigmCorner): ParadigmPatch {
  if (corner === "none") {
    return {
      tokens: { radius: radii(0, 0, 0) },
      controls: {
        ...corners(0),
        choice: { corner: { pointer: 0, touch: 0 } },
        switch: { corner: 0, thumb: { corner: 0 } },
        track: { corner: 0 },
        slider: { thumb: { corner: 0 } },
        popup: { corner: 0 },
      },
    };
  }
  if (corner === "sm") {
    return {
      tokens: { radius: radii(4, 4, 6) },
      controls: {
        ...corners(2),
        choice: { corner: { pointer: 2, touch: 4 } },
        popup: { corner: 4 },
      },
    };
  }
  if (corner === "md") {
    return {
      tokens: { radius: radii(8, 12, 14) },
      controls: {
        ...corners("control"),
        choice: { corner: { pointer: 6, touch: 8 } },
        popup: { corner: "container" },
      },
    };
  }
  if (corner === "lg") {
    return {
      tokens: { radius: radii(12, 16, 20) },
      controls: {
        ...corners("control"),
        choice: { corner: { pointer: 8, touch: 12 } },
        popup: { corner: "container" },
      },
    };
  }
  // Capsule the interactive controls. Container and modal radii stay with the base.
  return {
    controls: corners("full"),
  };
}

function borderPatch(border: ParadigmBorder): ParadigmPatch {
  if (border === "thin") {
    return {
      metrics: { stroke: { hairline: 0.5, control: 1 } },
      controls: { choice: { edge: { width: 0.5 } } },
    };
  }
  return {
    metrics: { stroke: { hairline: 1, control: 1 } },
    controls: { choice: { edge: { width: 1 } } },
  };
}

function borderContrastPatch(borderContrast: ParadigmBorderContrast): ParadigmPatch {
  if (borderContrast === "low") {
    const edge = veil(0.45);
    return {
      surfaces: {
        card: { border: edge },
        overlay: { border: veil(0.4) },
        modal: { border: veil(0.4) },
      },
      controls: {
        face: { raised: { border: edge } },
        choice: { edge: { color: veil(0.5) } },
        field: { edge: { color: edge, bottom: veil(0.7) } },
      },
    };
  }
  return {
    surfaces: {
      card: { border: "border" },
      overlay: { border: "border" },
      modal: { border: "border" },
    },
    controls: {
      face: { raised: { border: "border" } },
      choice: { edge: { color: "border" } },
      field: { edge: { color: "border", bottom: "border" } },
    },
  };
}

function speedPatch(speed: ParadigmSpeed): ParadigmPatch {
  if (speed === "off") {
    // The timing roles cannot be 0. Only the theme switch can.
    return {
      motion: {
        instant: timing(40, "out-cubic"),
        fast: timing(60, "out-cubic"),
        base: timing(100, "out-cubic"),
        slow: timing(150, "out-cubic"),
        slower: timing(220, "out-cubic"),
        presets: { themeSwitch: { kind: "none", duration: 0 } },
      },
    };
  }
  if (speed === "fast") {
    return {
      motion: {
        instant: timing(80, "out-cubic"),
        fast: timing(100, "out-cubic"),
        base: timing(160, "out-cubic"),
        slow: timing(260, "out-cubic"),
        slower: timing(400, "out-cubic"),
        presets: { themeSwitch: { kind: "fade", duration: 140 } },
      },
    };
  }
  if (speed === "normal") {
    return {
      motion: {
        instant: timing(120, "standard"),
        fast: timing(140, "standard"),
        base: timing(220, "standard"),
        slow: timing(360, "standard"),
        slower: timing(500, "standard"),
        presets: { themeSwitch: { kind: "dissolve", duration: 280 } },
      },
    };
  }
  return {
    motion: {
      instant: timing(160, "standard"),
      fast: timing(200, "standard"),
      base: timing(320, "standard"),
      slow: timing(480, "standard"),
      slower: timing(720, "standard"),
      presets: { themeSwitch: { kind: "radial-wipe", duration: 460 } },
    },
  };
}

function interactionPatch(interaction: ParadigmInteraction): ParadigmPatch {
  if (interaction === "tint") {
    return {
      feedback: {
        hover: { overlay: 0.06, fill: { color: "foreground", alpha: 0.08 } },
        press: { scale: 0.98, overlay: 0.1, primary: { opacity: 0.84 } },
      },
    };
  }
  if (interaction === "underline") {
    return {
      feedback: { focus: { style: "outline", width: 2, offset: 0 } },
      controls: {
        field: {
          edge: { sides: false, bottom: "primary-line" },
          focus: { line: true, width: 2, shape: "edge" },
        },
      },
    };
  }
  if (interaction === "lift") {
    return {
      feedback: {
        hover: { overlay: 0.08, fill: { color: "foreground", alpha: 0.06 } },
        press: { scale: 0.94, translateY: -1 },
      },
    };
  }
  return {
    feedback: { focus: { style: "outline", width: 2, offset: 2 } },
    controls: { field: { focus: { line: false, width: 2, shape: "ring" } } },
  };
}

interface Steps {
  readonly sm: number;
  readonly md: number;
  readonly lg: number;
}

interface DensityRow {
  readonly height: { readonly pointer: Steps; readonly touch: Steps };
  readonly icon: { readonly pointer: Steps; readonly touch: Steps };
  readonly density: {
    readonly pointer: { readonly pad: number; readonly gap: number };
    readonly touch: { readonly pad: number; readonly gap: number };
  };
  readonly control: {
    readonly pointer: { readonly padding: number; readonly gap: number };
    readonly touch: { readonly padding: number; readonly gap: number };
  };
  readonly item: {
    readonly pointer: { readonly inset: number; readonly pad: number; readonly bleed: number };
    readonly touch: { readonly inset: number; readonly pad: number; readonly bleed: number };
  };
  readonly hit: { readonly pointer: number; readonly touch: number };
}

const SIZE: Record<ParadigmSize, DensityRow> = {
  sm: {
    height: {
      pointer: { sm: 20, md: 24, lg: 28 },
      touch: { sm: 32, md: 40, lg: 44 },
    },
    icon: {
      pointer: { sm: 12, md: 16, lg: 16 },
      touch: { sm: 16, md: 16, lg: 20 },
    },
    density: {
      pointer: { pad: 8, gap: 8 },
      touch: { pad: 8, gap: 8 },
    },
    control: {
      pointer: { padding: 4, gap: 4 },
      touch: { padding: 8, gap: 8 },
    },
    item: {
      pointer: { inset: 0, pad: 4, bleed: 8 },
      touch: { inset: 8, pad: 8, bleed: 8 },
    },
    hit: { pointer: 0, touch: 44 },
  },
  md: {
    height: {
      pointer: { sm: 24, md: 28, lg: 32 },
      touch: { sm: 36, md: 44, lg: 48 },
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
  },
  lg: {
    height: {
      pointer: { sm: 28, md: 36, lg: 44 },
      touch: { sm: 44, md: 52, lg: 56 },
    },
    icon: {
      pointer: { sm: 16, md: 20, lg: 24 },
      touch: { sm: 20, md: 24, lg: 28 },
    },
    density: {
      pointer: { pad: 16, gap: 16 },
      touch: { pad: 24, gap: 16 },
    },
    control: {
      pointer: { padding: 12, gap: 8 },
      touch: { padding: 16, gap: 12 },
    },
    item: {
      pointer: { inset: 8, pad: 12, bleed: 8 },
      touch: { inset: 8, pad: 16, bleed: 8 },
    },
    hit: { pointer: 0, touch: 48 },
  },
};

function sizePatch(size: ParadigmSize): ParadigmPatch {
  return { metrics: SIZE[size] };
}

/**
 * Expand one L1 paradigm into a sparse L2 patch.
 * `defineTheme` merges it after the extended theme and before that call's own L2 fields.
 */
export function expandParadigm(paradigm: ThemeParadigm): ParadigmPatch {
  const parts: ParadigmPatch[] = [];
  if (paradigm.corner) parts.push(cornerPatch(paradigm.corner));
  if (paradigm.size) parts.push(sizePatch(paradigm.size));
  if (paradigm.border) parts.push(borderPatch(paradigm.border));
  if (paradigm.borderContrast) parts.push(borderContrastPatch(paradigm.borderContrast));
  if (paradigm.shadow) parts.push(shadowPatch(paradigm.shadow));
  if (paradigm.speed) parts.push(speedPatch(paradigm.speed));
  // Bounce lands before the explicit `interaction` axis below, so interaction wins the press.
  if (paradigm.bounce) parts.push(bouncePatch(paradigm.bounce));
  if (paradigm.interaction) parts.push(interactionPatch(paradigm.interaction));
  return parts.reduce<ParadigmPatch>((base, patch) => mergeSpec(base, patch), {});
}
