// An action the user presses.

import type { JSX, TextStyle, ViewProps, ViewStyle } from "nsh";
import {
  cleanup,
  computed,
  createAnimatedValue,
  effect,
  reduceMotion,
  signal,
  split,
  View,
} from "nsh";
import { Button as BaseButton, type ButtonProps as BaseButtonProps } from "nsh/base";

import {
  alpha,
  animate,
  buttonCorner,
  colors,
  control,
  controlFace,
  controlHeight,
  feedback,
  font,
  iconSize,
  motion,
  rounded,
  stroke,
} from "../../lib/ui/theme";
import type { AnyColorKey } from "../../lib/ui/theme";
import { disabledFadeClass } from "../../lib/ui/feedback";
import { Icon, IconLabel, type IconSource } from "../../lib/ui/icons";
import { inkClass, joinClass, lookClasses, stateProps, tintClass, weightClass } from "../../lib/ui/look";
import { buttonStateTransition, motionScale, Swap } from "../../lib/ui/motion";
import { outlineHover, outlineStyle } from "../../lib/ui/outline-look";
import {
  pressStretch,
  PressStretchContent,
  pressStretchControl,
  type PressStretchLook,
  pressStretchOwnsPress,
  withoutPressTransform,
} from "../../lib/ui/press-stretch";
import { sidePadding } from "../../lib/ui/sizes";
import { AsText, type Live, pointer, read } from "../../lib/ui/utils";
import { Spinner } from "./spinner";

// Public types and components

/** What the three buttons share: a press that may take time, and an icon. */
type SharedButtonProps = {
  /**
   * Runs when pressed; a disabled or pending one does not. A Promise it returns puts the button
   * in the pending look until it settles — rejected too — and takes no second press meanwhile.
   * The button handles the rejection by settling; report the error in the handler.
   */
  onPress?: () => unknown;
  /**
   * The icon (a lucide `IconNode`, such as `Plus`, or an image source, such as a set's SVG
   * `data:` URI), before a label or alone, sized and tinted by the variant, the size and the state.
   * @note (`IconNode` or an image source)
   */
  icon?: IconSource;
  /** Work started by it is going on: disabled, with a spinner in the icon's place. When given it
   * wins over an `onPress` Promise still running (`false` shows the button idle again).
   * @default false
   */
  pending?: boolean;
};

/** What the icon-only buttons add: a required name, and a glyph of the app's own. */
type IconOnlyProps = SharedButtonProps & {
  /**
   * What screen readers say. Required: an icon alone has no text to name it, so there is no
   * name to derive.
   * @note (required: an icon names nothing)
   */
  accessibilityLabel: string;
  /** Drawn after `icon`, as given: an icon of your own (`<Icon fill ... />`), a badge. */
  children?: JSX.Element;
};

/**
 * `nsh/base`'s Button in the look of `buttonLook`. Every base prop passes through; the style
 * props (`style`, `hoverStyle`, `activeStyle`, `focusVisibleStyle`, `disabledStyle`,
 * `expandedStyle`) go over the look's. `selected` and `selectedStyle` are not among them: a button
 * that stays chosen is a `Toggle`.
 */
export type ButtonProps = Omit<
  BaseButtonProps,
  "children" | "busy" | "selected" | "selectedStyle" | "onPress"
> & {
  /** Default `default`, the citrus fill: the main action.
   * @default "default"
   */
  variant?: ButtonVariant;
  /** Default `md`.
   * @default "md"
   */
  size?: ButtonSize;
  /**
   * Each string among the children is the label, in `buttonLabel`'s type (an icon before it
   * stays an icon); anything else is drawn as given. What the button draws is its name for
   * screen readers, which `accessibilityLabel` says when the app gives one.
   */
  children?: string | JSX.Element;
} & SharedButtonProps;

/**
 * A button of a `variant` and a `size`. Its width follows the label at once: a layout animation
 * would move every frame of the update, app-wide, so the motion stays on the leading glyph.
 */
export function Button(props: ButtonProps) {
  const [, rest] = split(props, SHELL_KEYS);
  const variant = () => props.variant ?? "default";
  const press = usePress(props);
  const { pending } = press;
  const pressed = signal(false);
  const options: ButtonLookOptions = {
    size: () => props.size,
    disabled: () => !!props.disabled || pending(),
    pressed,
    // `expanded` is the base's: the popup this button opens is shown.
    expanded: () => !!props.expanded,
  };
  const glyph = buttonGlyph(variant, options);
  const grow = growOn(pending);
  // Pending, the label stays and the spinner swaps with the leading icon through `Swap`, or grows
  // in before the label when there is none.
  const hasIcon = () => !!props.icon;
  const content = (
    <>
      <If when={hasIcon()}>
        <Swap
          value={pending() ? "pending" : "idle"}
          items={{
            idle: <Icon icon={props.icon!} {...glyph} class={tintClass(props.class)} />,
            pending: <Spinner diameter={glyph.size} tint={glyph.tint} />,
          }}
        />
      </If>
      <If when={pending() && !hasIcon()}>
        <View style={grow}>
          <Spinner diameter={glyph.size} tint={glyph.tint} />
        </View>
      </If>
      <AsText style={buttonLabel(options)}>{props.children}</AsText>
    </>
  );
  return buttonShell(props, rest, buttonLook(variant, options), press, content, {
    stretch: pressStretch(),
    layout: BUTTON_CONTENT,
    pressing: (on) => pressed.set(on),
  });
}

/**
 * An icon-only button in the look of `iconButtonLook`. Every base prop passes through; the style
 * props go over the look's. `icon` draws a lucide node sized and tinted by the look
 * (`iconButtonGlyph`); for anything else, pass it as `children` and spread `iconButtonGlyph` on it.
 * A button that stays chosen is a `Toggle`.
 */
export type IconButtonProps = Omit<
  BaseButtonProps,
  "children" | "accessibilityLabel" | "busy" | "selected" | "selectedStyle" | "onPress"
> & {
  /** Default `ghost`: bare until the pointer is over it; `secondary`: a neutral fill; `outline`: an edge, over a light fill or none; `destructive`: a dangerous action's.
   * @default "ghost"
   */
  variant?: IconButtonVariant;
  /** Default `md`: 28 points across with a pointer, 40 on a touch screen (`sm` 24, `lg` 32 with a pointer).
   * @default "md"
   */
  size?: IconButtonSize;
} & IconOnlyProps;

/** A square icon button. */
export function IconButton(props: IconButtonProps) {
  const [, rest] = split(props, SHELL_KEYS);
  const press = usePress(props);
  const options: IconButtonLookOptions = {
    variant: () => props.variant,
    size: () => props.size,
    disabled: () => !!props.disabled || press.pending(),
  };
  return iconShell(props, rest, iconButtonLook(options), iconButtonGlyph(options), press);
}

/**
 * A round icon button in the look of `roundButtonLook`. Every base prop passes through; the style
 * props go over the look's. `icon` draws a lucide node sized and tinted by the look
 * (`roundButtonGlyph`); pass an icon as `children` for anything custom (such as `fill`).
 */
export type RoundButtonProps = Omit<
  BaseButtonProps,
  "children" | "accessibilityLabel" | "busy" | "selected" | "selectedStyle" | "onPress"
> & {
  /** Default `default`, the citrus fill; `secondary` a neutral fill.
   * @default "default"
   */
  variant?: RoundButtonVariant;
  /** Default `md`: the diameter is a button's height at that size (28 with a pointer, 40 on a touch screen).
   * @default "md"
   */
  size?: ButtonSize;
  /** The diameter in points, over the scale. */
  diameter?: number;
} & IconOnlyProps;

/** A round icon button of a `variant`, a `size` or a `diameter`. */
export function RoundButton(props: RoundButtonProps) {
  const [, rest] = split(props, [...SHELL_KEYS, "diameter"]);
  const variant = () => props.variant ?? "default";
  const press = usePress(props);
  const options: RoundButtonLookOptions = {
    size: () => props.size,
    diameter: () => props.diameter,
    disabled: () => !!props.disabled || press.pending(),
  };
  const glyph = roundButtonGlyph(variant, options);
  return iconShell(props, rest, roundButtonLook(variant, options), glyph, press);
}

/**
 * The props of a popup's trigger part (`MenuTrigger`, `PopoverTrigger`): a button's, with an
 * `icon` and no children making it a square icon button named by `accessibilityLabel`, a string
 * child as its label, and an element child as the trigger itself.
 */
type PopupTrigger = Omit<ButtonProps, "children" | "size"> & {
  size?: ButtonSize;
  children?: string | JSX.Element;
};

/**
 * The element a popup's trigger part hands `nsh/base`, built once where the part is made and
 * placed by the popup without building it again on every layout. A single element is the trigger
 * itself — `nsh/base` hands its press, focus and open state to that element, and its own look,
 * test id and name stay — so no view goes between them. Which host it is follows the props: the
 * `If` picks the button (square for an `icon` and no children, else around a string child) or the
 * element child, so a `size`, `icon` or children that arrives later is followed.
 * Everything else is a JSX attribute or the spread's getter, read where the button draws it, so
 * it too follows; the child's kind is read there too, so a string and an element switch hosts
 * live. `open` is the popup's open state, the button's `expanded` fill; `hasPopup` defaults on.
 */
export function popupTriggerButton(
  props: PopupTrigger,
  open: () => boolean,
  kids: () => PopupTrigger["children"] = computed(() => props.children),
  press?: () => void,
) {
  const [, rest] = split(props, ["children"]);
  const label = () => typeof kids() === "string";
  const iconOnly = () => props.icon != null && kids() == null;
  const side = () => controlHeight[props.size ?? "md"];
  return (
    <If when={iconOnly() || label()} else={kids() ?? <View />}>
      <Button
        {...rest}
        variant={props.variant ?? "secondary"}
        onPress={press ?? props.onPress}
        expanded={open()}
        hasPopup={props.hasPopup ?? true}
        style={
          iconOnly()
            ? [{ width: side(), paddingHorizontal: 0 }, props.style ?? null]
            : (props.style ?? null)
        }
      >
        {kids()}
      </Button>
    </If>
  );
}

/**
 * The element an overlay's trigger or close part draws: the square icon button for an `icon` and
 * no children, and otherwise `Action` — a string child's `Button`, or the child itself, pressed
 * where it lies. `nsh/base` hands its own popovers' trigger element their press; the overlays of this
 * library own their open state, so the part passes the press here.
 */
export function triggerAction(props: PopupTrigger, press: () => void, open: () => boolean) {
  const kids = computed(() => props.children);
  const [, rest] = split(props, ["children"]);
  return (
    <If
      when={props.icon != null && kids() == null}
      else={
        <Action {...(rest as ActionProps)} onPress={press}>
          {kids()}
        </Action>
      }
    >
      {popupTriggerButton(rest as PopupTrigger, open, kids, press)}
    </If>
  );
}

/**
 * What a trigger's action takes: a string child wears the button, anything else presses where it
 * is. Every other view prop (`testID`, `class`, state styles, …) lands on the node it draws.
 */
export type ActionProps = Omit<
  ViewProps,
  | "children"
  | "onPress"
  | "onPressDown"
  | "onPressUp"
  | "accessibilityLabel"
  | "accessibilityHint"
  | "role"
> & {
  children?: string | JSX.Element;
  /** What screen readers call it, as a button's `accessibilityLabel` (`null` says nothing, as the base's). */
  accessibilityLabel?: string | null;
  /** What activating it does, for screen readers (`null` says nothing, as the base's). */
  accessibilityHint?: string | null;
  /** What it is for screen readers (`null` says nothing, as the base's). */
  role?: ViewProps["role"] | null;
  /** The button's variant, for a string child (default `secondary`).
   * @default "secondary"
   */
  variant?: ButtonVariant;
  disabled?: boolean;
  /** Runs when it is pressed; a disabled one does not. A Promise it returns is awaited while the
   * button child is pending. */
  onPress: () => unknown;
};

/**
 * A trigger's action: a string presses as a `Button` of its variant; anything else (an icon, a
 * glyph of its own) presses where it lies, in a view a screen reader still calls a button and the
 * keyboard still rings.
 */
export function Action(props: ActionProps) {
  const [own, rest] = split(props, [
    "children",
    "variant",
    "disabled",
    "onPress",
    "accessibilityLabel",
    "accessibilityHint",
    "role",
    "focusVisibleStyle",
  ]);
  // Read where drawn (`marker.tsx` reads in the same shape): a string wears a `Button`, anything
  // else presses where it lies. No root fragment around the chosen host: it would remount the
  // host when the action redraws, dropping the focus a dialog gives back.
  const kids = computed(() => own.children);
  return (
    <If
      when={typeof kids() === "string"}
      else={
        <View
          {...rest}
          accessible
          accessibilityLabel={own.accessibilityLabel ?? undefined}
          accessibilityHint={own.accessibilityHint ?? undefined}
          role={own.role ?? "button"}
          {...stateProps(() => ({ disabled: own.disabled }))}
          focusVisibleStyle={[feedback.focusRing(), own.focusVisibleStyle ?? null]}
          onPress={own.disabled ? undefined : own.onPress}
        >
          {kids()}
        </View>
      }
    >
      <Button
        {...rest}
        variant={own.variant ?? "secondary"}
        disabled={own.disabled}
        accessibilityLabel={own.accessibilityLabel ?? undefined}
        accessibilityHint={own.accessibilityHint ?? undefined}
        role={own.role ?? undefined}
        focusVisibleStyle={own.focusVisibleStyle}
        onPress={own.onPress}
      >
        {kids()}
      </Button>
    </If>
  );
}

// Shared button primitives
// Cross-file looks and the sizes they read.

/**
 * `default`: the citrus fill, the one main action of a decision area.
 * `secondary`: a neutral fill, the ordinary visible action.
 * `outline`: an edge, over a light fill or none, a quieter one.
 * `ghost`: bare until the pointer is over it, a quiet toolbar or inline
 * action. `destructive`: a destructive action, the danger tone's tint,
 * edge and text, as quiet as `secondary`. shadcn's `link` is not a look
 * of this library yet, so it is not a value here.
 */
export type ButtonVariant = "default" | "secondary" | "outline" | "ghost" | "destructive";

/** A button's size: 24 / 28 / 32 points with a pointer, 32 / 40 / 48 on a touch screen. */
export type ButtonSize = "sm" | "md" | "lg";

/** Options of `buttonLook`, `buttonLabel` and `buttonGlyph` (the same object for all three). */
export interface ButtonLookOptions {
  /** Default `md`. */
  size?: Live<ButtonSize | undefined>;
  /** No hover and no press feedback; dimmed through the shared disabled class (`disabledClass` / theme disabled face). */
  disabled?: Live<boolean | undefined>;
  /** Actively pressed down (managed by `Button` so pressed ink stays reactive). */
  pressed?: Live<boolean | undefined>;
  /** The anchored popup this button opens is shown: a quiet variant takes its hover fill. */
  expanded?: Live<boolean | undefined>;
  /** More style (a flex, a width, a margin), over the look's. */
  style?: Live<ViewStyle | undefined>;
}

/** The sizes of a size: the height, the label's and the icon's size, the horizontal padding. */
export interface ButtonDimensions {
  height: number;
  font: number;
  icon: number;
  pad: number;
}

/** Where a pending icon button without an `icon` draws its spinner: over its unseen children, centred. */
const ICON_INDICATOR: ViewStyle = {
  position: "absolute",
  top: 0,
  bottom: 0,
  start: 0,
  end: 0,
  alignItems: "center",
  justifyContent: "center",
};

/** The row a button's icon and label sit in: the look's own layout, and the stretch's counter-scale's. */
const BUTTON_CONTENT: ViewStyle = {
  flexDirection: "row",
  alignItems: "center",
  justifyContent: "center",
  // density: the button's own icon-to-label gap, 6 with a pointer and 8 on touch; no `metrics.control.gap`
  // step is 6/8 (it is 8/8, 8/12 in WinUI).
  gap: pointer ? 6 : 8,
};

/** How an icon-only button's glyph sits: in the button, in the stretch's counter-scale, and in the box that keeps its room under a spinner. */
const ICON_CONTENT: ViewStyle = { alignItems: "center", justifyContent: "center" };

/**
 * A button's props (spread them: `<Button {...buttonLook("default")}>`, or
 * on a `View` with `onPress`): its style and its states. One row, its label
 * centered, `shape.button` with continuous corners; 28 points tall with a
 * pointer, 40 on a touch screen (`sm` 24 / 32, `lg` 32 / 48), a hit
 * slop making a touch target 44 points. That height is a least one: a label the user's text size
 * grows takes the button past it, so the glyphs are never cut. Under the pointer a secondary button
 * deepens, a ghost gets a whisper of the text color, a filled one a touch
 * of transparency; pressed it sinks by the theme's `press.scale` (none with reduced motion) and
 * shades (a secondary button's fill deepens, a filled one dims). Keyboard
 * focus: `feedback.focusRing()`. Disabled: at the theme's disabled opacity, no hover or press (a filled one on the secondary surface, dimmed with its label). Pair it with
 * `buttonLabel` for the label and `buttonGlyph` for an icon. Its fill, edge, corner, ink, weight and opacity in every
 * state are `class` (under NSH's state variants), so an app's `class` overrides them — `hover:bg-primary` on a
 * button, `text-primary` on its label; the rest is style.
 */
export function buttonLook(variant: Live<ButtonVariant> = "default", o?: ButtonLookOptions) {
  return lookAsClasses(
    buttonStyles(variant, o),
    () => read(o?.style),
    () => buttonClasses(variant, o),
  );
}

/**
 * The label's ink and weight as classes on the button (`text-*`, `active:` ink, `font-*`), the
 * states an app restyles with a `class` of its own; and the fill an open trigger wears, on
 * `aria-expanded:`. The label itself is a `Text` with no colour: it inherits these.
 */
function buttonClasses(
  variant: Live<ButtonVariant>,
  o?: ButtonLookOptions,
): (string | undefined)[] {
  const weight = weightClass(font.weight("label"));
  const v = read(variant) ?? "default";
  const open = openFill(o, v);
  // One ink while disabled: it must beat the pressed ink, and two state classes do not order
  // against each other (a theme that replaces the face dims the content only).
  if (read(o?.disabled)) return [inkClass(feedback.disabled.ink), weight, open];
  return [
    inkClass(buttonInkAt(v, "rest")),
    inkClass(buttonInkAt(v, "active"), "active"),
    weight,
    open,
  ];
}

/**
 * The fill of an open trigger, as `aria-expanded:` classes: shadcn styles only `outline`, `ghost`
 * and `secondary` with it, so a filled or destructive button keeps its rest look. The shade such a
 * fill adds is the rest face's already, so only the classes are taken.
 */
function openFill(o: ButtonLookOptions | undefined, variant: ButtonVariant | undefined) {
  if (read(o?.disabled) || !read(o?.expanded)) return undefined;
  if (variant !== "outline" && variant !== "ghost" && variant !== "secondary") return undefined;
  return lookClasses(hoverFill(variant), "aria-expanded").class || undefined;
}

/** `buttonLook`'s states as styles, before the fill, edge, corner, ink and opacity become classes. */
const buttonStyles = (variant: Live<ButtonVariant>, o?: ButtonLookOptions) =>
  faceStates({
    variant: () => read(variant) ?? "default",
    disabled: o?.disabled,
    box: () => {
      const { height, pad } = dimensions(o);
      const corner = buttonCorner(read(o?.size) ?? "md");
      // The least height is the size's: a label the user's text size grows takes the button past it.
      return {
        minHeight: height,
        paddingHorizontal: sidePadding(pad, height, corner),
        ...rounded(corner),
        ...BUTTON_CONTENT,
      };
    },
    side: () => dimensions(o).height,
  });

/**
 * The label of a `buttonLook` of the same options: 13 points with a pointer, 15 on a touch screen
 * (`sm` 12 / 14, `lg` 14 / 17). Its ink and its weight are the button's classes, which the label
 * inherits: `<Button class="text-primary font-bold">` restyles it.
 */
export function buttonLabel(o?: ButtonLookOptions): TextStyle {
  return {
    get fontSize() {
      return dimensions(o).font;
    },
  };
}

/** An icon beside the label of a `buttonLook` (`<Icon {...buttonGlyph(..)} />`): its size and color. */
export function buttonGlyph(variant: Live<ButtonVariant> = "default", o?: ButtonLookOptions) {
  return {
    get size() {
      return dimensions(o).icon;
    },
    get tint() {
      return ink(variant, o);
    },
  };
}

/** An icon-only button's variants: `ghost` bare until the pointer is over it, `secondary` a neutral fill, `outline` an edge over a light fill or none, `destructive` a dangerous action's. */
export type IconButtonVariant = "ghost" | "secondary" | "outline" | "destructive";

/**
 * An icon-only button's size: the theme's three control heights, `md` the middle (`sm` and
 * `lg` the steps under and over it, so an icon button and a `Button` of the same size stand the
 * same height).
 */
export type IconButtonSize = "sm" | "md" | "lg";

/** Options of `iconButtonLook` and `iconButtonGlyph`. */
export interface IconButtonLookOptions {
  /** `ghost` (default): bare until the pointer is over it; `secondary`: a neutral fill; `outline`: an edge, no fill; `destructive`: its icon in the danger tone, the tone's tint under the pointer. Read where the look is applied, so a variant the app changes follows. */
  variant?: Live<IconButtonVariant | undefined>;
  /** Default `md`: 28 points across with a pointer, 40 on a touch screen (`sm` and `lg` a step either side). */
  size?: Live<IconButtonSize | undefined>;
  /** No hover and no press feedback; dimmed at the theme's disabled opacity. */
  disabled?: Live<boolean | undefined>;
}

/**
 * An icon-only button's props (spread them on a `Button` or a `View` with
 * `onPress`): a square of the theme's `controlHeight.md` (28 with a pointer,
 * 40 on a touch screen, 44 in Apple's metrics; a hit slop makes 44),
 * `buttonCorner(size)`; `size` reads the control heights (24 / 28 / 32
 * with a pointer). A ghost by default, a neutral fill as
 * `secondary`, the danger tone's under the pointer as `destructive`. Pressed it sinks by `press.compactScale` (none with reduced
 * motion).
 */
export function iconButtonLook(o: IconButtonLookOptions = {}) {
  const side = () => controlHeight[read(o.size) ?? "md"];
  const states = faceStates({
    variant: () => read(o.variant) ?? "ghost",
    disabled: o.disabled,
    compact: true,
    box: () => ({
      width: side(),
      height: side(),
      ...ICON_CONTENT,
      ...rounded(buttonCorner(read(o.size) ?? "md")),
    }),
    side,
  });
  return lookAsClasses(states, undefined, () => [inkClass(iconButtonInk(o))]);
}

/**
 * The ink of an icon button's content, as a class on the button (what the app draws in it inherits
 * it) and as its glyph's tint: a button's of its variant, muted when bare. One ink while disabled,
 * as a `disabled:` class does not order against a variant's.
 */
function iconButtonInk(o: IconButtonLookOptions): string {
  const variant = read(o.variant) ?? "ghost";
  if (read(o.disabled)) return feedback.disabled.ink;
  return variant === "ghost" ? colors.mutedForeground : buttonInkAt(variant, "rest");
}

/** The icon of an `iconButtonLook` of the same options: 15 points with a pointer, 18 on a touch screen (`sm` and `lg` a step either side); the variant's ink (the danger tone's, the text's on a grey fill or in an outline, muted bare). */
export function iconButtonGlyph(o: IconButtonLookOptions = {}) {
  return {
    get size() {
      return iconGlyph[read(o.size) ?? "md"];
    },
    get tint() {
      return iconButtonInk(o);
    },
  };
}

/** A round icon button's variants: `default` the citrus fill, `secondary` a neutral fill. */
export type RoundButtonVariant = "default" | "secondary";

/** Options of `roundButtonLook` and `roundButtonGlyph`. */
export interface RoundButtonLookOptions {
  /** Default `md`: the diameter is a button's height at that size (28 with a pointer, 40 on a touch screen). */
  size?: Live<ButtonSize | undefined>;
  /** The diameter in points, over the scale: geometry, where a scale would be off. */
  diameter?: Live<number | undefined>;
  /** No hover and no press feedback; dimmed at the theme's disabled opacity. */
  disabled?: Live<boolean | undefined>;
}

/** The icon of a `roundButtonLook` of the same options: 42% of its diameter, on the fill's color. */
export function roundButtonGlyph(
  variant: Live<RoundButtonVariant> = "default",
  o?: RoundButtonLookOptions,
) {
  return {
    get size() {
      return roundDiameter(o) * ROUND_GLYPH_RATIO;
    },
    get tint() {
      return roundButtonInk(variant, o);
    },
  };
}

// Private helpers

/** The ink of a round button's content: the pair of the fill it is on. */
const roundButtonInk = (variant: Live<RoundButtonVariant>, o?: RoundButtonLookOptions) =>
  buttonInkAt(read(variant) ?? "default", read(o?.disabled) ? "disabled" : "rest");

/** What tells the three buttons' looks apart: the variant, the box, and how a press sinks. */
interface FaceOptions {
  variant: () => ButtonVariant;
  disabled?: Live<boolean | undefined>;
  /** The size, the corner and the content's layout. */
  box: () => ViewStyle;
  /** The side a finger aims at, which the hit slop makes up to a touch target. */
  side: () => number;
  /** An icon-only button: it sinks by `press.compactScale`. */
  compact?: boolean;
  /** The face at rest, where it is not the variant's `restFace`. */
  rest?: () => ViewStyle;
  /** The face it turns over to when disabled, where it is not the variant's `disabledFace`. */
  off?: () => ViewStyle | undefined;
}

/** The states the three buttons share, as styles, before a look turns them into classes. */
function faceStates({ variant, disabled, box, side, compact, rest, off }: FaceOptions): LookStates {
  return {
    get style(): ViewStyle {
      return {
        ...box(),
        borderWidth: stroke.control,
        ...(rest?.() ?? restFace(variant())),
        ...buttonStateTransition(),
      };
    },
    get hoverStyle(): ViewStyle | undefined {
      return read(disabled) ? undefined : hoverFill(variant());
    },
    get activeStyle(): ViewStyle | undefined {
      if (read(disabled)) return undefined;
      const style = pressFace(variant(), compact);
      return pressStretchOwnsPress() ? withoutPressTransform(style) : style;
    },
    get focusVisibleStyle(): ViewStyle {
      return feedback.focusRing();
    },
    get disabledClass(): string {
      return disabledLook(off ? off() : disabledFace(variant()));
    },
    get hitSlop(): number | undefined {
      return feedback.touchSlop(side());
    },
  };
}

/**
 * The disabled look as classes: the theme's replacing face, or the shared content fade where the
 * theme dims instead.
 */
function disabledLook(face: ViewStyle | null | undefined): string {
  const faceClass = face ? lookClasses(face, "disabled").class : "";
  return [faceClass, disabledFadeClass()].filter(Boolean).join(" ");
}

/** A variant while it is pressed. */
function pressFace(variant: ButtonVariant, compact = false): ViewStyle | undefined {
  if (variant === "outline") return outlinePress(compact);
  if (variant === "secondary") return secondaryPress(compact);
  const bare = compact ? "ghost" : "surface";
  const intent = filled(variant) ? "primary" : variant === "destructive" ? "destructive" : bare;
  return feedback.press(intent, { compact, ink: buttonInk(variant) }).activeStyle;
}

/** A press on an outline control: its own pressed fill and shade, or the theme's state layer over the resting ones; the edge stays. */
function outlinePress(compact = false): ViewStyle {
  const { edge, press, pressShadow } = control("button").outline;
  return {
    ...feedback.press("ghost", { compact }).activeStyle,
    ...(press === null ? {} : { backgroundColor: press }),
    ...(pressShadow === null ? {} : { boxShadow: pressShadow }),
    borderColor: edge,
  };
}

/** A press on a secondary control: the pressed surface of a raised one, its own pressed fill, or the theme's state layer over the rest one. */
function secondaryPress(compact = false): ViewStyle {
  const { press, raised } = control("button").secondary;
  const style = feedback.press(raised ? "surface" : "ghost", {
    compact,
    ink: buttonInk("secondary"),
  }).activeStyle;
  return press === null ? style : { ...style, backgroundColor: press };
}

/**
 * A look's styles as the props a control wears: the fill, edge, corner, ink, weight and opacity of
 * the resting, `hover`, `active`, `focus-visible` and `disabled` states as `class` (so an
 * app's `class`, which comes after it, overrides them, as in `hover:bg-destructive`), and the rest
 * as style: what a class cannot say, such as a press transform or a shade. `extra` is style the caller adds over the look's
 * resting style; `classes` is the host's own classes for the states a look splits itself (ink and
 * weight), read in place of the look's state classes.
 */
function lookAsClasses(
  looks: LookStates,
  extra?: () => ViewStyle | null | undefined,
  classes?: () => (string | undefined)[],
) {
  // Each part of the look is split once per read: its class and its rest both come from that split.
  const face = computed(() => lookClasses(looks.style));
  const hoverClass = computed(() => lookClasses(looks.hoverStyle, "hover"));
  const activeClass = computed(() => lookClasses(looks.activeStyle, "active"));
  const focusVisible = computed(() => lookClasses(looks.focusVisibleStyle));
  const focusVisibleClass = computed(() => lookClasses(looks.focusVisibleStyle, "focus-visible"));
  const disabledClass = computed(() => looks.disabledClass ?? "");
  return {
    get class(): string {
      return [
        face().class,
        ...(classes?.() ?? []),
        hoverClass().class,
        activeClass().class,
        focusVisibleClass().class,
        disabledClass(),
      ]
        .filter(Boolean)
        .join(" ");
    },
    get style(): ViewStyle {
      return { ...face().rest, ...extra?.() };
    },
    get hoverStyle(): ViewStyle | undefined {
      return hoverClass().rest;
    },
    get activeStyle(): ViewStyle | undefined {
      return activeClass().rest;
    },
    get focusVisibleStyle(): ViewStyle | undefined {
      return focusVisible().rest;
    },
    get hitSlop(): number | undefined {
      return looks.hitSlop as number | undefined;
    },
  };
}

/**
 * A button's press: `run` calls its `onPress`, and `pending` holds while a Promise it returned is
 * unsettled (resolved or rejected; concurrent runs are counted), unless the `pending` prop says. A
 * Promise is handled here, so the rejection does not surface as unhandled; the handler reports its
 * own error. Cleanup stops updates after unmount.
 */
function usePress(props: Pick<SharedButtonProps, "onPress" | "pending">) {
  const active = signal(false);
  let runs = 0;
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  return {
    pending: () => props.pending ?? active(),
    run() {
      const result = props.onPress?.();
      if (!isThenable(result)) return;
      runs += 1;
      active.set(true);
      const finish = () => {
        runs -= 1;
        if (alive && runs === 0) active.set(false);
      };
      try {
        result.then(finish, finish);
      } catch (error) {
        finish();
        throw error;
      }
    },
  };
}

const isThenable = (value: unknown): value is PromiseLike<unknown> =>
  value != null && typeof (value as { then?: unknown }).then === "function";

/** A look's states. */
type LookStates = PressStretchLook;

/** The props the shell writes itself, each as its own prop: a spread object is read once and keeps
 * the appearance it was built in. The rest are `nsh/base`'s. */
const SHELL_KEYS = [
  "style",
  "hoverStyle",
  "activeStyle",
  "focusVisibleStyle",
  "disabledStyle",
  "hitSlop",
  "variant",
  "size",
  "icon",
  "pending",
  "children",
  "onPress",
  "onPressDown",
  "onPressUp",
] as const;

/**
 * The base button all three draw: the look under the app's own styles, the press stretch (the
 * button follows the pointer and its `content` counter-scales, laid out by `layout`) and the
 * pending state. `props` is the component's own, read where the node is drawn; `rest` is every base
 * prop the component leaves alone.
 */
function buttonShell(
  props: Omit<ButtonProps, "variant" | "size" | "children">,
  rest: BaseButtonProps,
  look: ReturnType<typeof lookAsClasses>,
  press: ReturnType<typeof usePress>,
  content: JSX.Element,
  o: {
    stretch: ReturnType<typeof pressStretch>;
    layout: ViewStyle;
    pressing?: (on: boolean) => void;
  },
): JSX.Element {
  return (
    <BaseButton
      {...rest}
      {...pressStretchControl(o.stretch, props, look, {
        pressable: () => !press.pending(),
        pressing: o.pressing,
      })}
      class={joinClass(look.class, props.class)}
      disabled={!!props.disabled || press.pending()}
      busy={press.pending()}
      onPress={() => press.run()}
    >
      <PressStretchContent
        stretch={o.stretch}
        layout={o.layout}
        host={[look.style, props.style ?? null]}
        hostClass={props.class}
      >
        {content}
      </PressStretchContent>
    </BaseButton>
  );
}

/** `buttonShell` around a glyph alone, in the look's size and tint: `IconButton` and `RoundButton`. */
function iconShell(
  props: Omit<IconButtonProps, "variant" | "size">,
  rest: BaseButtonProps,
  look: ReturnType<typeof lookAsClasses>,
  glyph: ReturnType<typeof iconButtonGlyph>,
  press: ReturnType<typeof usePress>,
): JSX.Element {
  const { pending } = press;
  const grow = growOn(pending);
  const kids = props.children;
  const hidden = (): ViewStyle | undefined => (pending() ? { opacity: 0 } : undefined);
  const content = (
    <>
      <If when={props.icon}>
        <Swap
          value={pending() ? "pending" : "idle"}
          items={{
            idle: (
              <IconLabel
                icon={props.icon!}
                label={props.accessibilityLabel}
                size={glyph.size}
                tint={glyph.tint}
                class={tintClass(props.class)}
              />
            ),
            pending: <Spinner diameter={glyph.size} tint={glyph.tint} />,
          }}
        />
      </If>
      <If when={kids != null}>
        <View style={[ICON_CONTENT, hidden()]}>{kids}</View>
      </If>
      <If when={pending() && !props.icon}>
        <View style={ICON_INDICATOR}>
          <View style={grow}>
            <Spinner diameter={glyph.size} tint={glyph.tint} />
          </View>
        </View>
      </If>
    </>
  );
  return buttonShell(props, rest, look, press, content, {
    stretch: pressStretch({ compact: true }),
    layout: ICON_CONTENT,
  });
}

/** A button's measures at its size: the theme's height and icon, and the button's own label and side padding. */
const dimensions = (o?: ButtonLookOptions): ButtonDimensions => {
  const size = read(o?.size) ?? "md";
  return { height: controlHeight[size], icon: iconSize[size], ...buttonText[size] };
};

/**
 * The label size and the side padding, by size: compact with a pointer, roomier on a touch screen.
 * A capsule's padding grows with its height (`sidePadding`).
 *
 * density: both are the button's own. No type role has either tier's label sizes (`caption` is
 * 11/12, `detail` 12/13, `body` 13/15, `label` 14/15), and no `metrics` step has the paddings
 * (`control.padding` is 8/8).
 */
const buttonText: Record<ButtonSize, Pick<ButtonDimensions, "font" | "pad">> = {
  sm: { font: pointer ? 12 : 14, pad: pointer ? 8 : 12 },
  md: { font: pointer ? 13 : 15, pad: pointer ? 12 : 16 },
  lg: { font: pointer ? 14 : 17, pad: pointer ? 16 : 20 },
};

const filled = (variant: ButtonVariant) => variant === "default";

/**
 * The ink a state layer mixes into a button's face: the pair of the face it is drawn on. A filled
 * button's is its primary face's, a secondary button's the `secondary` fill's own where the theme
 * fills with that colour (else the text's), and a bare variant's the text's.
 */
const buttonInk = (variant: ButtonVariant): AnyColorKey =>
  filled(variant)
    ? "primary-foreground"
    : variant === "destructive"
      ? "destructive"
      : variant === "secondary" &&
          control("button").secondary.style.backgroundColor === colors.secondary
        ? "secondary-foreground"
        : "foreground";

/** A secondary control at rest: a flat fill, or the raised face in a theme that raises it. */
function secondaryStyle(): ViewStyle {
  return control("button").secondary.style;
}

/** A disabled secondary control where the theme replaces the face: the disabled surface, without its edge on a flat one. */
function secondaryDisabledStyle(): ViewStyle {
  const face = replacedFace(feedback.disabled.style);
  if (control("button").secondary.raised) return face;
  return {
    ...face,
    borderColor: "transparent",
    boxShadow: "none",
  };
}

/** A secondary control under the pointer: the hover surface of a raised one, its own hover fill, or the theme's state layer over the rest one. */
function secondaryHoverStyle(): ViewStyle {
  const { hover, raised } = control("button").secondary;
  if (raised) return feedback.hoverSurface(buttonInk("secondary"));
  return hover === null ? feedback.hoverStyle(buttonInk("secondary")) : { backgroundColor: hover };
}

/** The fill a pointer would add to a variant, with no colour of its own. */
function hoverFill(variant: ButtonVariant): ViewStyle | undefined {
  if (feedback.hoverOverlay > 0) {
    return feedback.hoverStyle(buttonInk(variant));
  }
  if (filled(variant)) return feedback.hoverPrimary();
  if (variant === "destructive") {
    // The theme states this wash as a share of the danger tone: `feedback.hoverDestructiveTint`.
    return { backgroundColor: alpha(colors.destructive, feedback.hoverDestructiveTint) };
  }
  return variant === "ghost"
    ? feedback.hoverStyle()
    : variant === "outline"
      ? outlineHover()
      : secondaryHoverStyle();
}

/** The fill, edge and shade of a variant at rest: the face every other state paints over. A
 * disabled button's own face is `disabledFace`. */
function restFace(variant: ButtonVariant): ViewStyle {
  if (filled(variant)) return { ...controlFace("primary").style, opacity: 1 };
  if (variant === "destructive") return control("button").destructive.style;
  if (variant === "outline") return outlineStyle();
  if (variant === "ghost") {
    return {
      backgroundColor: "transparent",
      borderColor: "transparent",
    };
  }
  return secondaryStyle();
}

/**
 * The face a disabled button turns over to, where one does: the theme's disabled surface where it
 * states one (a bare toggle stays bare, an outline keeps the theme's edge), and a filled button on
 * the secondary surface. Else `undefined`: the rest face stands and only the content dims.
 */
function disabledFace(variant: ButtonVariant): ViewStyle | undefined {
  if (variant === "outline") return outlineStyle();
  if (feedback.disabled.replaceFace) {
    if (variant === "ghost") {
      return { backgroundColor: "transparent", borderColor: "transparent", boxShadow: "none" };
    }
    return variant === "secondary"
      ? secondaryDisabledStyle()
      : replacedFace(feedback.disabled.style);
  }
  return filled(variant) ? replacedFace(secondaryStyle()) : undefined;
}

/** A face that replaces the resting one whole, with the shade it states or none. */
const replacedFace = (style: ViewStyle): ViewStyle => ({
  ...style,
  boxShadow: style.boxShadow ?? "none",
  // The replacing face is a whole face: the resting one's paint, which a class cannot take back,
  // goes with it.
  backgroundImage: style.backgroundImage ?? "none",
});

/** The states a button's ink is read in: the rest look, pressed and disabled. */
type ButtonInkState = "rest" | "active" | "disabled";

/**
 * The color a variant's label and glyph take in a state: the ink class on the button, and the tint
 * an icon takes (a tint is not inherited, so the glyph is told).
 */
function buttonInkAt(variant: ButtonVariant, state: ButtonInkState): string {
  if (state === "disabled") return feedback.disabled.ink;
  if (filled(variant)) {
    return state === "active" ? feedback.pressedInk("primary") : controlFace("primary").ink;
  }
  if (variant === "destructive") return control("button").destructive.ink;
  if (state === "active") return feedback.pressedInk("surface");
  // A secondary button's ink pairs with its fill; the bare variants take the text's.
  return variant === "secondary" ? control("button").secondary.ink : colors.foreground;
}

/** The color of a button's icon now: the state the button is in, read where the icon is drawn. */
function ink(live: Live<ButtonVariant>, o?: ButtonLookOptions) {
  const state: ButtonInkState = read(o?.disabled)
    ? "disabled"
    : read(o?.pressed)
      ? "active"
      : "rest";
  return buttonInkAt(read(live) ?? "default", state);
}

/**
 * An icon-only button's glyph, by size: compact with a pointer, roomier on a touch screen.
 *
 * density: no `iconSize` step is 13/16, 15/18 or 16/18 in both tiers (`sm` is 12/16 but `sm`'s
 * button glyph is 13 on a pointer; `md` is 16/20, `lg` 20/24), so each glyph stays the button's
 * own.
 */
const iconGlyph: Record<IconButtonSize, number> = {
  sm: pointer ? 13 : 16,
  md: pointer ? 15 : 18,
  lg: pointer ? 16 : 18,
};

/** The diameter of a round button: `diameter` if given, else a button's height at `size`. */
const roundDiameter = (o?: RoundButtonLookOptions) =>
  read(o?.diameter) ?? controlHeight[read(o?.size) ?? "md"];

/**
 * A round icon button's props (a composer's send, a player's play):
 * `default` the citrus fill, `secondary` a neutral fill; `size` across (28 with a
 * pointer, 40 on a touch screen, a hit slop making 44), or `diameter` points
 * across exactly. Under the pointer it lightens; pressed it sinks by `press.compactScale`
 * (none with reduced motion).
 */
function roundButtonLook(
  variant: Live<RoundButtonVariant> = "default",
  o: RoundButtonLookOptions = {},
) {
  const v = () => read(variant) ?? "default";
  const side = () => roundDiameter(o);
  const states = faceStates({
    variant: v,
    disabled: o.disabled,
    compact: true,
    box: () => ({ width: side(), height: side(), borderRadius: side() / 2, ...ICON_CONTENT }),
    side,
    rest: () => (v() === "default" ? controlFace("primary").style : secondaryStyle()),
    // Where the theme states no disabled face, a filled one only fades: its glyph has no label to
    // keep readable on the secondary surface.
    off: () => (feedback.disabled.replaceFace ? disabledFace(v()) : undefined),
  });
  return lookAsClasses(states, undefined, () => [inkClass(roundButtonInk(variant, o))]);
}

/** How much of a round button's diameter its icon takes. */
const ROUND_GLYPH_RATIO = 0.42;

/**
 * A scale for a leading glyph that grows in (from half, out of nothing) on `motion.fast` each
 * time `key` changes: a new icon, or the spinner taking its place. At once with reduced motion.
 */
function growOn(key: () => unknown) {
  const grow = createAnimatedValue(1);
  let shown = key();
  let active = false;
  let generation = 0;
  effect(() => {
    const next = key();
    if (next === shown) return;
    shown = next;
    if (reduceMotion()) {
      generation++;
      active = false;
      grow.set(1);
      return;
    }
    // A settled glyph grows from nothing; an interrupted one continues from where it is.
    if (!active) grow.set(0);
    active = true;
    const mine = ++generation;
    void animate(grow, 1, motion.fast).then((result) => {
      if (mine === generation && result.finished) active = false;
    });
  });
  return {
    opacity: grow,
    transform: [
      { scale: grow.interpolate({ inputRange: [0, 1], outputRange: [motionScale.grow, 1] }) },
    ],
  } satisfies ViewStyle;
}
