// Charts drawn from marks, with a legend and a tooltip.

import type { StyleProp, TextStyle, ViewStyle } from "nsh";
import { split, Text, View } from "nsh";
import {
  Plot as BasePlot,
  PlotAxis as BasePlotAxis,
  type PlotAxisProps,
  type PlotProps as BasePlotProps,
} from "nsh/base/plot";

import {
  alpha,
  chart,
  colors,
  control,
  font,
  resolveSurface,
  rounded,
  stroke,
  surfaceBorderWidth,
} from "../../lib/ui/theme";
import { hairlineSize, joinClass, lookClasses } from "../../lib/ui/look";
import { tabularNumerals } from "../../lib/ui/typography";

// Every mark, so a chart asks one module for its parts and their look.
export {
  Arc,
  Area,
  Bar,
  Cell,
  Dot,
  Grid,
  Line,
  Pie,
  PlotAppearScope,
  PlotLabel,
  RadialGrid,
  RadialLine,
  Rule,
  Sankey,
  Treemap,
} from "nsh/base/plot";

/**
 * A plot's axis whose labels wear tabular figures: values that change or sit in a column do not
 * jump. `labelClass` and `labelStyle` still go over the look.
 */
export function PlotAxis(props: PlotAxisProps) {
  return <BasePlotAxis {...props} labelClass={joinClass(tabularNumerals, props.labelClass)} />;
}

/**
 * How a plot shows the row under the pointer: `"line"` (default) a hairline over a line or an
 * area, `"band"` a soft band the width of a bar's band over bars, `false` none.
 */
export type PlotCrossLine = false | "line" | "band";

/**
 * A plot's props. `nsh/base`'s every prop passes through; `crossLine` says which cross line the
 * pointer draws, and the cross line's own `crossLineClass` / `crossLineStyle` go over its look, as
 * they do on a `nsh/base` plot. A mark still styles its own hover dot (`hoverDotClass` /
 * `hoverDotStyle`).
 */
export type PlotProps<T = any> = BasePlotProps<T> & {
  /** Which cross line the pointer draws. `false` leaves it out, for a plot whose bars need none.
   * @default "line"
   */
  crossLine?: PlotCrossLine;
};

/**
 * A plot (`nsh/base`'s `Plot`) wearing this library's hover parts: the cross line under the pointer
 * (a hairline by default, a band over bars; `crossLine`) and the hover's dot, sized and ringed
 * the same under every theme.
 * Every base prop passes through, so an app sizes it and gives it its marks; a mark whose dot needs
 * its series' color styles it (`hoverDotStyle={plotHoverDot(color)}`).
 */
export function Plot<T = any>(props: PlotProps<T>) {
  const [own, rest] = split(props, [
    "crossLine",
    "dotClass",
    "dotStyle",
    "crossLineClass",
    "crossLineStyle",
  ]);
  const line = () => plotCrossLineLook(own.crossLine);
  const dotStyle =
    own.dotClass === undefined ? [plotDotStyle, own.dotStyle ?? null] : (own.dotStyle ?? null);
  return (
    <BasePlot
      {...rest}
      dotClass={own.dotClass === undefined ? plotDotClass : own.dotClass}
      dotStyle={dotStyle}
      crossLineClass={own.crossLineClass ?? line()?.crossLineClass}
      crossLineStyle={own.crossLineStyle ?? line()?.crossLineStyle}
    />
  );
}

/**
 * A colored square and a label, for chart legends.
 */
export function Legend(props: {
  color: string;
  label: string;
  value?: string;
  /** Tailwind classes on the row, after its look. */
  class?: string;
  /** Tailwind classes toggled on the row. */
  classList?: Record<string, boolean | null | undefined>;
  /** Style over the row. `style` wins over `class`. */
  style?: StyleProp<ViewStyle>;
}) {
  const [, rest] = split(props, ["color", "label", "value", "class", "classList", "style"]);
  return (
    <View
      {...rest}
      class={props.class}
      classList={props.classList}
      style={[{ flexDirection: "row", alignItems: "center", gap: 6 }, props.style ?? null]}
    >
      <View
        style={{
          ...legendSwatch,
          backgroundColor: props.color,
        }}
      />
      <Text class="text-muted-foreground" style={{ fontSize: font.size("body") }}>
        {props.label}
        <If when={props.value}>
          <Text class={joinClass("text-foreground", tabularNumerals)}> {props.value}</Text>
        </If>
      </Text>
    </View>
  );
}

// Shared plot primitives: the series colors and the chart marks' own look, for marks an app draws.

/** The series' colors, in order (`theme.json`'s `chart-1` to `chart-5`): the theme's own five
 * where its palette states them, else the primary, `info`, `success`, `warning` and
 * `destructive`, so an app's first series carries the main action's color. Rises and falls take `colors.success` / `colors.destructive`. */
export const seriesColors = (): string[] => [
  chart.chart1,
  chart.chart2,
  chart.chart3,
  chart.chart4,
  chart.chart5,
];

/** The `i`th series' color, cycling through the five. */
export const seriesColor = (i: number): string => {
  const palette = seriesColors();
  return palette[i % palette.length];
};

/** Colors for categories that must read apart at a glance (sectors,
 * regions, platforms), in order: the primary's lead, then the theme's info,
 * warning, success and destructive tones. */
export const categoryColors = (): string[] => {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const c of [
    chart.chart1,
    colors.info,
    colors.warning,
    colors.success,
    chart.chart3,
    chart.chart2,
    chart.chart4,
    chart.chart5,
    colors.destructive,
  ]) {
    if (!seen.has(c)) {
      seen.add(c);
      out.push(c);
      if (out.length === 5) break;
    }
  }
  return out;
};

/** A grid's hairlines (`<Grid style={plotGrid()}>`): the theme's line. */
export const plotGrid = () => ({ stroke: colors.line });

/** A baseline, the grid's zero or its foot: firmer than the grid, the border's color. */
export const plotBaseline = () => ({ stroke: colors.border });

/** A reference (an open, a target): a dashed line of `color` (default the
 * text's) at 28%, quieter than the marks. */
export const plotReference = (color?: string) => ({
  // The app's own series colour, only drawn quieter: not a theme value.
  stroke: alpha(color ?? colors.foreground, 0.28),
  strokeDasharray: "2 4",
});

/**
 * The cross line under the pointer (`Plot`'s `crossLine`): a hairline of
 * the theme's line over a line or an area; `band`, the accent's wash over
 * the width of a bar's band, over bars.
 */
function plotCrossLine(o?: { band?: boolean }) {
  const look = () => lookClasses({ backgroundColor: o?.band ? colors.accent : colors.line });
  return {
    get crossLineClass(): string {
      return joinClass(
        o?.band ? "w-full h-full" : `${hairlineSize(stroke.hairline, "width")} h-full`,
        look().class,
      );
    },
    get crossLineStyle(): ViewStyle | undefined {
      return look().rest;
    },
  };
}

/** A plot's cross line for its `crossLine`, read where the plot is drawn. */
const plotCrossLineLook = (crossLine: PlotCrossLine | undefined) =>
  crossLine === false ? undefined : plotCrossLine({ band: crossLine === "band" });

/** The hover's dot (a `Plot`'s `dotClass`). */
const plotDotClass = "rounded-full";

/** The dot's geometry: its size, and the ring that cuts it out of its line. */
const plotDotStyle: ViewStyle = {
  width: 10,
  height: 10,
  borderWidth: 2, // fixed: a gap cut around the dot, not a control's edge.
};

/** A legend's swatch: smaller than the hover's dot, its corners just eased. */
const legendSwatch: ViewStyle = { width: 9, height: 9, borderRadius: 2.5 };

/** The hover's dot on a line (`hoverDotStyle`): its series' color, ringed in
 * the inset's, so it cuts out of the line. */
export const plotHoverDot = (color: string): ViewStyle => ({
  backgroundColor: color,
  borderColor: resolveSurface({ role: "inset" }).style.backgroundColor,
});

/** A wash under a line (an `Area`'s `backgroundStyle`): `color` at `top`
 * opacity (default 18%) fading out to the baseline. */
export const plotWash = (color: string, top = 0.18): ViewStyle => ({
  // A fade from the series' own colour to nothing: a gradient, not a theme value.
  backgroundImage: `linear-gradient(to bottom, ${alpha(color, top)}, ${alpha(color, 0)})`,
});

/** The values on the axes (a `PlotAxis`'s `labelStyle`): small, monospaced,
 * tabular and quiet, so the marks lead. */
export const plotAxisText = (): TextStyle => ({
  fontSize: font.size("micro"),
  fontFamily: font.mono,
  color: colors.mutedForeground,
});

/** A floating tooltip's card: the hint surface's ink, the popup corner radius. */
export const plotTooltip = (): ViewStyle => {
  const material = resolveSurface({ layer: "tooltip" }).style;
  const edge = material.borderColor;
  return {
    ...material,
    borderWidth: surfaceBorderWidth(typeof edge === "string" ? edge : undefined),
    ...rounded(control("popup").corner),
    paddingHorizontal: 10,
    paddingVertical: 8,
    gap: 6,
  };
};

/** A tooltip's title over its values: a small, monospaced, muted label. */
export const plotTooltipTitle = (): TextStyle => ({
  fontSize: font.size("micro"),
  fontFamily: font.mono,
  letterSpacing: 0.8,
  color: colors.mutedForeground,
});
