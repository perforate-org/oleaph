// Switching between the panels of one page.

import type { JSX, StyleProp, ViewRef, ViewStyle } from "nsh";
import { cleanup, computed, context, effect, signal, split, Text, View } from "nsh";
import {
  Tab as BaseTab,
  type TabProps as BaseTabProps,
  Tabs as BaseTabs,
  type TabsProps as BaseTabsProps,
} from "nsh/base";

import { colors, control, feedback, follow, font, motion, rounded, shape, stroke } from "../../lib/ui/theme";
import { selectionHaptic } from "../../lib/ui/haptics";
import { Icon, type IconSource } from "../../lib/ui/icons";
import { joinClass, lookClasses, tintClass, weightClass } from "../../lib/ui/look";
import { motionClass } from "../../lib/ui/motion";
import {
  segmentActiveStyle,
  segmentClass,
  segmentHoverStyle,
  segmentIconSize,
  segmentLabelSize,
  type SegmentLook,
  type SegmentState,
  segmentTrack,
} from "../../lib/ui/segment-look";
import { BAR_TEXT_CAP, controlSize } from "../../lib/ui/sizes";
import { type ChangeDetails, type ChangeReport, createControllable } from "../../lib/ui/state";
import { type Live, partTestID, read } from "../../lib/ui/utils";

/** Pill track (`default`) or underlined (`line`) tab list. */
export type TabsListVariant = "default" | "line";

/** A tab strip's size: the theme's small control height for `sm`, `controlSize.tabs` for `md`, and
 * `controlHeight.lg` for `lg`. A `line` list ignores it and keeps the `md` geometry. */
export type TabsSize = "sm" | "md" | "lg";

/**
 * Composition root: the selected tab value, then lists and panels. `nsh/base`
 * has no value-holding root — the list is {@link TabsList}.
 */
export type TabsProps = {
  /** The selected tab (controlled). Leave it out and the root keeps the state. */
  value?: string;
  /** The tab selected at first, while `value` is not set. */
  defaultValue?: string;
  /** The user selected a tab: its `value`. The root sets it when `value` is not set.
   * `details.reason` is `"itemPress"` when a tab was pressed, `"itemRemoved"` when the selected
   * tab leaves and another is proposed. */
  onValueChange?: (value: string, details: ChangeDetails) => void;
  /** The direction the list runs: `horizontal` or `vertical`.
   * @default "horizontal"
   */
  orientation?: "horizontal" | "vertical";
  children?: JSX.Element;
  /** Tailwind classes on the root, after its direction. */
  class?: string | null;
  /** Tailwind classes toggled on the root. They pass through with the other view props. */
  classList?: Record<string, boolean | null | undefined>;
  style?: StyleProp<ViewStyle>;
};

/** `nsh/base`'s Tabs (the tablist). Base props pass through. */
export type TabsListProps = BaseTabsProps & {
  variant?: TabsListVariant;
  /**
   * Height of the `md` track: `sm` is the theme's small control height with a smaller label,
   * `md` is `controlSize.tabs`, and `lg` is `controlHeight.lg` with the label role, a larger
   * icon and larger padding. The `line` variant ignores it (including `lg`).
   * @default "md"
   */
  size?: TabsSize;
  /** Span the row, the tabs sharing its width (a touch screen always does). */
  fill?: Live<boolean>;
  /** Tailwind classes on the hairline under a `line` list, after its look's. */
  ruleClass?: string | null;
};

/** A tab in the list. String children become the label, and the elements after it follow it in the
 * title's row (an app's `Badge` for a count); an icon alone makes a square segment. */
export type TabsTriggerProps = Omit<BaseTabProps, "selected" | "children"> & {
  value: string;
  /** The icon before the label: a lucide node, or an image source. With no children it is the whole
   * segment — a square the height of the plate, no label — so give the tab an
   * `accessibilityLabel`: nothing on screen names it. */
  icon?: IconSource;
  children?: string | JSX.Element;
};

/** Panel for one `value`. Hidden while another value is selected. */
export type TabsContentProps = {
  value: string;
  children?: JSX.Element;
  /** Tailwind classes on the panel, after its visibility. */
  class?: string | null;
  /** Tailwind classes toggled on the panel. */
  classList?: Record<string, boolean | null | undefined>;
  style?: StyleProp<ViewStyle>;
};

/** Composition root: selected value, then list and content. */
export function Tabs(props: TabsProps) {
  const [, rest] = split(props, [
    "value",
    "defaultValue",
    "onValueChange",
    "orientation",
    "children",
    "class",
    "classList",
    "style",
  ]);
  const state = createControllable<string>({
    // Read the app's `value` where the value is read: a root follows it on every render.
    get value() {
      return props.value ?? undefined;
    },
    defaultValue: props.defaultValue ?? "",
    onValueChange: (next, details) => props.onValueChange?.(next, details),
  });
  const value = state.value;
  const orientation = () => props.orientation ?? "horizontal";
  // The triggers mounted in this root, in mount order, so a selected tab that leaves can hand
  // the selection to the next enabled one, or the previous when there is no next.
  const triggers = signal<{ value: string; disabled: () => boolean }[]>([]);
  const panels = signal<{ value: string; view: ViewRef }[]>([]);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const pendingRemoval = signal<{ at: number; value: string } | undefined>(undefined);
  const register = (trigger: { value: string; disabled: () => boolean }) => {
    triggers.update((list) => [...list, trigger]);
    return () => {
      const list = triggers();
      const at = list.indexOf(trigger);
      triggers.update((current) => current.filter((item) => item !== trigger));
      if (at === -1 || value() !== trigger.value) return;
      // Wait for this update's removals to settle: a whole Tabs unmount leaves no triggers.
      if (pendingRemoval() === undefined) {
        setTimeout(() => {
          const pending = pendingRemoval();
          pendingRemoval.set(undefined);
          if (!pending || !alive || value() !== pending.value) return;
          const remaining = triggers();
          if (remaining.some((item) => item.value === pending.value)) return;
          const next = remaining.slice(pending.at).find((item) => !item.disabled());
          const previous = remaining
            .slice(0, pending.at)
            .toReversed()
            .find((item) => !item.disabled());
          const target = next ?? previous;
          if (target) state.setValue(target.value, { reason: "itemRemoved" });
        }, 0);
        pendingRemoval.set({ at, value: trigger.value });
      }
    };
  };

  const registerPanel = (panel: { value: string; view: ViewRef }) => {
    panels.update((list) => [...list, panel]);
    return () => panels.update((list) => list.filter((item) => item !== panel));
  };
  const controls = (target: string) => {
    const views = panels()
      .filter((panel) => panel.value === target)
      .map((panel) => panel.view);
    return views.length === 0 ? undefined : views.length === 1 ? views[0] : views;
  };

  return (
    <TabsContext.Provider
      value={{
        value,
        orientation,
        change: state.setValue,
        register,
        registerPanel,
        controls,
      }}
    >
      <View
        {...rest}
        class={joinClass(undefined, props.class)}
        classList={props.classList}
        style={[
          {
            // The list, then the panel, a gap apart — a row of the two when the list is vertical.
            flexDirection: orientation() === "vertical" ? "row" : "column",
            alignItems: "stretch",
            gap: 8,
          },
          props.style ?? null,
        ]}
      >
        {props.children}
      </View>
    </TabsContext.Provider>
  );
}

/** The tab list: a pill track or an underline, with the traveling indicator. */
export function TabsList(props: TabsListProps) {
  const ctx = useTabs();
  const [, rest] = split(props, [
    "variant",
    "size",
    "fill",
    "class",
    "classList",
    "style",
    "indicatorClass",
    "indicatorStyle",
    "ruleClass",
    "children",
  ]);
  const variant = () => props.variant ?? "default";
  // An underlined strip has one size: `size` (including `lg`) is ignored for `line`, which keeps
  // the `md` geometry.
  const size = (): TabsSize => (variant() === "line" ? "md" : (props.size ?? "md"));
  const orientation = (): "horizontal" | "vertical" => ctx?.orientation() ?? "horizontal";
  const fill = () => !!props.fill;
  const look = computed(() => listLook(variant(), size(), fill, orientation));
  // The underline's hairline is a view of its own: its own class and style, read where it is drawn.
  const underline = computed(() => underlineTabsLook({ orientation }));

  const list = (
    <ListVariantContext.Provider value={variant}>
      <SizeContext.Provider value={size}>
        <FillContext.Provider value={fill}>
          <BaseTabs
            {...rest}
            orientation={props.orientation ?? orientation()}
            testID={props.testID}
            class={joinClass(look().class, props.class)}
            classList={props.classList}
            indicatorClass={joinClass(look().indicatorClass, props.indicatorClass)}
            indicatorStyle={[look().indicatorStyle, props.indicatorStyle ?? null]}
            style={[look().style, props.style ?? null]}
          >
            {props.children}
          </BaseTabs>
        </FillContext.Provider>
      </SizeContext.Provider>
    </ListVariantContext.Provider>
  );

  // The rule is drawn beside the list only while the variant is `line`, and which variant that
  // is stays a question of the moment: `If` asks it again when the list's variant changes, so a
  // list that switches to `line` after mount gets its rule, and one that switches away loses it.
  return (
    <If when={variant() === "line"} else={list}>
      <View style={{ alignSelf: "stretch" }}>
        <View
          testID={partTestID(props.testID, "rule")}
          class={joinClass(underline().ruleClass, props.ruleClass)}
          style={underline().ruleStyle}
        />
        {list}
      </View>
    </If>
  );
}

/** A tab in the list. Selection follows the root {@link Tabs} value. */
export function TabsTrigger(props: TabsTriggerProps) {
  const ctx = useTabs();
  const variant = ListVariantContext();
  const size = SizeContext();
  const fill = FillContext();
  // Re-read the tab label when its text changes; the computed value keeps a single read.
  const children = computed(() => props.children);
  const [, rest] = split(props, [
    "value",
    "children",
    "class",
    "classList",
    "style",
    "hoverStyle",
    "activeStyle",
    "focusVisibleStyle",
    "disabledStyle",
    "selectedStyle",
    "hitSlop",
    "onPress",
    "accessibilityControls",
  ]);
  const orientation = (): "horizontal" | "vertical" => ctx?.orientation() ?? "horizontal";
  // The words among the children are the label; the elements after them (a `Badge`) follow it.
  const parts = computed(() => {
    const child = children() as unknown;
    const list: unknown[] = Array.isArray(child) ? child : [child];
    const words = list.filter((c) => typeof c === "string" || typeof c === "number");
    const label = words.join("").trim();
    return {
      label: label === "" ? undefined : label,
      after: list.filter(
        (c) => c != null && c !== false && typeof c !== "string" && typeof c !== "number",
      ) as JSX.Element[],
    };
  });
  const label = () => parts().label;
  const iconOnly = () => children() === undefined && props.icon !== undefined;
  const look = computed(() => listLook(variant(), size(), fill, orientation));
  const selected = () => (ctx ? ctx.value() === props.value : false);
  // Its value and disabled state, for the root to choose another when the selected tab leaves.
  if (ctx) cleanup(ctx.register({ value: props.value, disabled: () => !!props.disabled }));
  const tab = computed(() =>
    look().tab(
      {
        selected: () => selected(),
        disabled: () => !!props.disabled,
      },
      iconOnly(),
    ),
  );

  const drawn = (
    <TabWeightContext.Provider value={true}>
      <BaseTab
        {...rest}
        accessibilityControls={props.accessibilityControls ?? ctx?.controls(props.value)}
        selected={selected()}
        onPress={() => {
          // A press on the already selected tab is not a change: it does not tick.
          if (!props.disabled && !selected()) selectionHaptic();
          ctx?.change(props.value, { reason: "itemPress" });
          props.onPress?.();
        }}
        class={joinClass(tab().class, props.class)}
        classList={props.classList}
        style={[tab().style, props.style ?? null]}
        hoverStyle={[tab().hoverStyle ?? null, props.hoverStyle ?? null]}
        activeStyle={[tab().activeStyle ?? null, props.activeStyle ?? null]}
        focusVisibleStyle={[tab().focusVisibleStyle, props.focusVisibleStyle ?? null]}
        // The tab's own disabled and selected looks are classes (over the app's `class` above); the
        // app's `*Style` props are the app's, and still win over them.
        disabledStyle={props.disabledStyle}
        selectedStyle={props.selectedStyle}
        hitSlop={props.hitSlop ?? tab().hitSlop}
      >
        {label() !== undefined || iconOnly() ? (
          <TabTitle name={label()} icon={props.icon} selected={selected()}>
            {parts().after}
          </TabTitle>
        ) : (
          children()
        )}
      </BaseTab>
    </TabWeightContext.Provider>
  );

  return drawn;
}

/** Content for one value. Hidden, not unmounted, while another value is selected. */
export function TabsContent(props: TabsContentProps) {
  const ctx = useTabs();
  const [, rest] = split(props, ["value", "children", "class", "classList", "style"]);
  const shown = () => (ctx ? ctx.value() === props.value : false);
  const panel = signal<ViewRef | null>(null);
  effect(() => {
    const view = panel();
    if (!view || !ctx) return;
    return ctx.registerPanel({ value: props.value, view });
  });
  const attach = (view: ViewRef | null) => panel.set(view);
  return (
    <View
      {...rest}
      ref={attach}
      role="tabpanel"
      // Kept mounted while hidden: out of the accessibility tree too, not only off the screen.
      accessibilityElementsHidden={!shown()}
      class={joinClass(undefined, props.class)}
      classList={props.classList}
      style={[{ display: shown() ? "flex" : "none" }, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

/** The gap between a tab title's icon and its label. */
const TAB_ICON_GAP = 6;

/** The room a tab title's icon takes at `sm` and `md`: the icon and the gap after it. At `lg` the
 * icon is the theme's middle one (`iconSize.md`). */
export const TAB_ICON_ROOM = segmentIconSize("md") + TAB_ICON_GAP;

/**
 * A tab's label (with its icon, and what the app puts after it): the icon's two tints
 * crossing over as the indicator arrives (`motion.base`). Its ink and weight are the
 * tab's (`TabsTrigger` puts the resting and `selected:` ink and weight on the tab as
 * classes), inherited here, so an app's `class` on the tab restyles the label; a label
 * paired with a strip of the app's own states its weight here instead. Its children follow
 * the label in the row, with their own looks (an app's `Badge` for a count). It keeps its
 * natural width (never truncated) and reports it without the icon (`onWidth`):
 * the same whether the icon shows or not, so a row deciding on its icons by it
 * never flips back. A `name` and no icon is a labelled tab; an
 * icon and no `name` is the whole segment, for an icon-only tab.
 */
export function TabTitle(props: {
  /** The label: left out, the title is its icon alone (an icon-only tab). */
  name?: string;
  selected: boolean;
  /** After the label, in the row: an app's own `Badge` for a count, say. */
  children?: JSX.Element;
  /** The icon before the name, in the muted color: a lucide `IconNode`, or an image source, such as
   * a set's SVG `data:` URI. */
  icon?: IconSource;
  underline?: boolean;
  onWidth?: (bare: number) => void;
  /** Tailwind classes on the label row, after its look's. */
  class?: string;
  /** Tailwind classes toggled on the label row. */
  classList?: Record<string, boolean | null | undefined>;
  /** Over the label row. */
  style?: StyleProp<ViewStyle>;
}) {
  const on = follow(() => (props.selected ? 1 : 0), motion.base);
  const size = SizeContext();
  const iconSide = () => segmentIconSize(size());
  // The tab states the label's weight when there is one around it (`TabsTrigger`); a label on its
  // own states its own, as a plain class the caller's `class` still overrides.
  const tabWeight = TabWeightContext();
  const stateWeight = (): string | undefined =>
    props.selected && control("tabs").selectedWeight
      ? weightClass(control("tabs").selectedWeight)
      : undefined;
  const ownWeight = (): string | undefined =>
    tabWeight ? undefined : (stateWeight() ?? weightClass(font.weight("label")));
  // An underlined strip's label takes the accent, a filled one its indicator's ink.
  const listVariant = ListVariantContext();
  const chosenInk = () =>
    listVariant() === "line" || props.underline ? colors.primaryInk : control("tabs").indicator.ink;
  const away = on.interpolate({ inputRange: [0, 1], outputRange: [1, 0] });
  return (
    <View
      class={joinClass(ownWeight(), props.class)}
      classList={props.classList}
      onLayout={({ bounds }) =>
        props.onWidth?.(bounds.size.width - (props.icon ? iconSide() + TAB_ICON_GAP : 0))
      }
      style={[
        { flexDirection: "row", alignItems: "center", gap: TAB_ICON_GAP, flexShrink: 0 },
        props.style ?? null,
      ]}
    >
      <If when={props.icon}>
        <View style={{ width: iconSide(), height: iconSide() }}>
          <View style={{ position: "absolute", opacity: away }}>
            <Icon
              icon={props.icon!}
              size={iconSide()}
              tint={colors.mutedForeground}
              class={tintClass(props.class)}
            />
          </View>
          <View style={{ position: "absolute", opacity: on }}>
            <Icon
              icon={props.icon!}
              size={iconSide()}
              tint={chosenInk()}
              class={tintClass(props.class)}
            />
          </View>
        </View>
      </If>
      <If when={!!props.name}>
        <Text
          // The ink and the weight are the tab's, as classes: this text sets neither, so it inherits
          // both and an app's `class` on the tab reaches it. Its own `transition-colors` eases that
          // inherited ink between the resting and the chosen one.
          class={motionClass("colors")}
          // The filled strip is a box its labels share, so they stop at a bar's step; an underlined
          // row scrolls and grows, and follows the user's text size all the way.
          maxFontSizeMultiplier={
            listVariant() === "line" || props.underline ? undefined : BAR_TEXT_CAP
          }
          style={{
            numberOfLines: 1,
            fontSize: segmentLabelSize(size()),
          }}
        >
          {props.name}
        </Text>
      </If>
      {props.children}
    </View>
  );
}

// Private looks

/** Options of `tabsLook`. */
interface TabsLookOptions {
  /**
   * `sm`: `controlHeight.sm`; `md`: `controlSize.tabs` (the theme's medium control height);
   * `lg`: `controlHeight.lg`. Read where it is drawn.
   */
  size?: Live<TabsSize>;
  /** Span the strip, the tabs sharing its width (always on a touch screen). */
  fill?: Live<boolean>;
  /** The direction the tabs run: a row (`horizontal`, the default) or a column (`vertical`),
   * where the plate spans the selected tab's width. Read where it is drawn. */
  orientation?: Live<"horizontal" | "vertical">;
}

/**
 * A tab strip's look: the shared segmented track (`segmentTrack`) with a plate for the selected tab.
 * A `vertical` strip lays the tabs in a column and the plate across the selected tab.
 * `tab(state)`: a tab's props. Pair each tab with a `TabTitle`.
 */
function tabsLook(o?: TabsLookOptions) {
  const vertical = () => read(o?.orientation) === "vertical";
  const track = segmentTrack({ chosen: "selected", size: o?.size, fill: o?.fill, vertical });
  return {
    get class(): string {
      return track.class;
    },
    get style(): ViewStyle {
      return track.style;
    },
    get indicatorClass(): string {
      return track.plateClass;
    },
    get indicatorStyle(): ViewStyle {
      // Across the list the plate fills the track: the top and bottom in a row, the start and end
      // in a column, a step in either way.
      const step = track.inset;
      return {
        ...(vertical() ? { start: step, end: step } : { top: step, bottom: step }),
        ...track.plateStyle,
      };
    },
    tab: track.segment,
  };
}

/**
 * An underlined tab strip's look: tabs as wide as their labels
 * (`controlSize.tabs` high), a 2-point accent line (`indicatorClass`, its place in
 * `indicatorStyle`) at the strip's bottom that travels and stretches to the selected tab, over a
 * hairline (`rule`, a view under the strip: outside a scroll view holding it, so its clipping
 * never cuts the line). A `vertical` strip stacks its tabs and puts the line and the hairline at
 * the start. The line, the hairline and the tabs' paint are classes (the app's `class`,
 * `indicatorClass` and `ruleClass` come after them). `tab(state)`: a tab's props (its paint as
 * classes, hover on
 * the others, a press that dims, the focus ring, dimmed while disabled).
 */
function underlineTabsLook(o?: { orientation?: Live<"horizontal" | "vertical"> }) {
  const vertical = () => read(o?.orientation) === "vertical";
  // The accent line, and the hairline under the strip.
  const line = (): ViewStyle => ({
    borderRadius: TAB_LINE / 2,
    backgroundColor: colors.primaryLine,
  });
  const rule = (): ViewStyle => ({ backgroundColor: colors.line });
  return {
    /** An underlined list has no track of its own: the app's `class` stands alone on it. */
    get class(): string {
      return "";
    },
    get style(): ViewStyle {
      return vertical()
        ? { flexDirection: "column", alignItems: "flex-start", gap: 2, paddingStart: 3 }
        : { flexDirection: "row", gap: 20, paddingTop: 3 };
    },
    get indicatorClass(): string {
      return lookClasses(line()).class;
    },
    get indicatorStyle(): ViewStyle {
      return vertical()
        ? { start: 0, width: TAB_LINE, ...lookClasses(line()).rest }
        : { bottom: 0, height: TAB_LINE, ...lookClasses(line()).rest };
    },
    get ruleClass(): string {
      return lookClasses(rule()).class;
    },
    get ruleStyle(): ViewStyle {
      return vertical()
        ? {
            pointerEvents: "none",
            position: "absolute",
            top: 0,
            bottom: 0,
            start: 0,
            width: stroke.hairline,
          }
        : {
            pointerEvents: "none",
            position: "absolute",
            left: 0,
            right: 0,
            bottom: 0,
            height: stroke.hairline,
          };
    },
    tab(state: SegmentState, iconOnly?: boolean): SegmentLook {
      // The tab's box: its corner and its (transparent) edge, and the label's ink and weight — the
      // resting ones and the `selected:` accent, so an app's `class` on the tab restyles the label.
      const face = (): ViewStyle => ({
        ...rounded(shape.control),
        borderWidth: stroke.control,
        borderColor: "transparent",
      });
      return {
        get class(): string {
          return [lookClasses(face()).class, segmentClass("selected", state, colors.primaryInk)]
            .filter(Boolean)
            .join(" ");
        },
        get style(): ViewStyle {
          return {
            minHeight: controlSize.tabs,
            // An icon-only segment has no label to pad: a square the strip's height.
            ...(iconOnly
              ? { paddingHorizontal: 0, ...(vertical() ? {} : { minWidth: controlSize.tabs }) }
              : { paddingHorizontal: TAB_PAD }),
            // The hairline sits past the tab: below it in a row, at its start in a column.
            ...(vertical() ? { marginStart: 4 } : { marginBottom: 4 }),
            justifyContent: "center",
            ...lookClasses(face()).rest,
          };
        },
        get hoverStyle() {
          return segmentHoverStyle(state);
        },
        get activeStyle(): ViewStyle | undefined {
          return segmentActiveStyle(state);
        },
        get focusVisibleStyle() {
          return feedback.focusRing();
        },
      };
    },
  };
}

// Private helpers

/** The pad at an underlined tab's sides. */
const TAB_PAD = 0;

/** The line an underlined strip draws: 2 points, the accent, along the whole tab. */
const TAB_LINE = 2;

function listLook(
  variant: TabsListVariant,
  size: TabsSize,
  fill: Live<boolean> | undefined,
  orientation: Live<"horizontal" | "vertical">,
) {
  return variant === "line"
    ? underlineTabsLook({ orientation })
    : tabsLook({ size, fill, orientation });
}

type TabsContextValue = {
  value: () => string;
  change: (value: string, details?: ChangeReport) => boolean;
  orientation: () => "horizontal" | "vertical";
  /** Registers a trigger while it is mounted; the returned cleanup takes it out. */
  register: (trigger: { value: string; disabled: () => boolean }) => () => void;
  /** Registers a panel while it is mounted; the returned cleanup takes it out. */
  registerPanel: (panel: { value: string; view: ViewRef }) => () => void;
  /** The panels linked to a tab value, for `accessibilityControls`. */
  controls: (value: string) => ViewRef | ViewRef[] | undefined;
};

const TabsContext = context<TabsContextValue | null>(null);
const ListVariantContext = context<() => TabsListVariant>(() => "default");
const SizeContext = context<() => TabsSize>(() => "md");
const FillContext = context<() => boolean>(() => false);
/** Whether the tab around a label states its weight as classes (`TabsTrigger` does: it is the view an
 * app's `class` restyles). A label drawn on its own states its own weight. */
const TabWeightContext = context(false);

function useTabs() {
  return TabsContext();
}
