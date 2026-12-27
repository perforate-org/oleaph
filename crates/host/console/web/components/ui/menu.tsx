// A list of actions opened from a button.

import type { JSX, StyleProp, TextProps, TextStyle, ViewProps, ViewStyle } from "nsh";
import { computed, context, keymap, platform, split, Text, View } from "nsh";
import {
  Menu as BaseMenu,
  MenuButton as BaseMenuButton,
  type MenuButtonProps as BaseMenuButtonProps,
  MenuItem as BaseMenuItem,
  type MenuItemProps as BaseMenuItemProps,
  type MenuProps as BaseMenuProps,
  MenuSeparator as BaseMenuSeparator,
  type MenuSeparatorProps as BaseMenuSeparatorProps,
  type OpenChangeReason,
  Submenu as BaseSubmenu,
  type SubmenuProps as BaseSubmenuProps,
} from "nsh/base";
import { t } from "nsh/i18n";

import {
  colors,
  control,
  controlHeight,
  cornerCurve,
  feedback,
  font,
  iconSize,
  resolveSurface,
  rounded,
  shape,
  stroke,
  surfaceBorderWidth,
} from "../../lib/ui/theme";
import {
  buttonLabel,
  buttonLook,
  type ButtonProps,
  type ButtonSize,
  type ButtonVariant,
  popupTriggerButton,
} from "./button";
import { currentRowInk, fillInkClass, popupRowGroup } from "../../lib/ui/feedback";
import { ChevronLeft, ChevronRight, Icon, type IconSource } from "../../lib/ui/icons";
import { popupHost } from "../../lib/ui/layer";
import { joinClass, lookClasses, tintClass, weightClass } from "../../lib/ui/look";
import {
  backdrop,
  itemRadius,
  itemSpacing,
  listPadding,
  menuIndicator,
  MenuMark,
  type MenuPresentation,
  menuPresentsPopup,
  popInStyles,
  PopupChildren,
  type PopupPositioning,
  type PopupSide,
  popupSurface,
  rowVerticalPad,
  sheetGrabber,
  sheetTopBand,
} from "../../lib/ui/popup";
import {
  baseChange,
  type ChangeDetails,
  type ControllableState,
  createControllable,
  createOpenState,
  createSlot,
  inputSource,
  type OpenState,
  type Slot,
} from "../../lib/ui/state";
import { AsText, pointer } from "../../lib/ui/utils";

// The channel a menu row reports its `value` through. `MenuContent` and `ContextMenuContent` draw
// the same row parts, so the channel between a container and its rows lives here with the menu.

/** A row's `value` and how the user chose it, as the container above the row takes it. */
type MenuAction = (value: string, details: ChangeDetails) => void;

/** Read by a row with a `value`; provided by the content above it (`null` where rows are not in one,
 * as in `MenuButton`'s platform menu). */
export const MenuActionContext = context<MenuAction | null>(null);

/** A menu row's least height and its type: compact with a pointer, a
 * finger's row on a touch screen. */
export interface MenuItemDimensions {
  /** The least height of a row: one with a line under its label grows past it. */
  height: number;
  font: number;
  /** A note's size (a shortcut, a value). */
  note: number;
  /** A leading icon's or a check's size. */
  icon: number;
}

/** Options of `menuItemLook`. */
export interface MenuItemLookOptions {
  /** The label starts where a checkable row's does, past the mark's room, as shadcn's `inset`. */
  inset?: boolean;
  /** More style (a justification, a padding), over the look's. */
  style?: ViewStyle;
}

/** Options of `menuItemNote` and `menuItemGlyph`. */
export interface MenuItemTextOptions {
  /** The row's `destructive`: the danger tone on its label, note and icon. */
  destructive?: boolean;
}

/** Options of `menuPopup`. */
export interface MenuPopupOptions {
  /** The side of its trigger it opens on (its `placement`), which it comes in from: `"bottom"` unless set. */
  side?: PopupSide;
  /** With a pointer, its least width in points: 200 unless set. */
  minWidth?: number;
  /** How the list presents itself; `"auto"` follows the platform and the window. */
  presentation?: MenuPresentation;
}

/** The props of `MenuGroupLabel`: the title, plus every text prop (`style`, `numberOfLines`, …), spread after the label's own. */
export type MenuGroupLabelProps = Omit<TextProps, "children"> & {
  /** The title itself. */
  children?: string;
  /** Lines it up with checkable rows' labels, past the mark they hold. */
  inset?: boolean;
};

/** Why a menu closed (`onOpenChange`'s `details.reason`): `nsh/base`'s `OpenChangeReason`, under this part's name. */
export type MenuOpenChangeReason = OpenChangeReason;

/**
 * The root: it owns whether the menu is open, and the trigger slot. It draws no view of its own,
 * so it takes no view props: they go to the trigger and the content.
 */
export type MenuProps = {
  open?: boolean | null;
  defaultOpen?: boolean;
  children?: JSX.Element;
  onOpenChange?: (open: boolean, details: ChangeDetails<MenuOpenChangeReason>) => void;
  onOpen?: () => void;
  onClose?: () => void;
  onCancel?: () => void;
};

/**
 * The popup. Every prop of `nsh/base`'s Menu passes through but the ones the root owns;
 * `popupStyle` / `backdropStyle` / starting styles go over `menuPopup`. `side` (default
 * `bottom`), `align` (default `start`), `sideOffset` (default `4`) and `collisionPadding` place
 * it as `nsh/base`'s `placement`, `align`, `offset` and `margin` do.
 */
export type MenuContentProps = Omit<
  BaseMenuProps,
  | "trigger"
  | "open"
  | "defaultOpen"
  | "onOpenChange"
  | "onOpen"
  | "onClose"
  | "onCancel"
  | "placement"
  | "offset"
  | "margin"
> &
  PopupPositioning & {
    /** How the list presents itself: `"auto"` (a popup at the trigger on the desktops, a sheet at
     * the bottom on phones and tablets), `"popover"` or `"sheet"`; on the desktops a sheet shows
     * the top band and the grabber. A change while open applies at the next opening. */
    presentation?: MenuPresentation;
    /** Show the grabber at the top of a sheet (`"auto"` / `"sheet"`; a popup ignores it). The
     * default shows it on the desktop sheet; pass `false` for a sheet the app drags another way. */
    grabber?: boolean;
    /** The grabber's classes, over the theme's sheet look. */
    grabberClass?: string | null;
    /** The grabber's inline style, over the theme's sheet look. */
    grabberStyle?: StyleProp<ViewStyle>;
    /** Decoration inside the grabber, above the scrolling rows. */
    grabberContent?: JSX.Element;
    /** What screen readers call the grabber (default `ui.sheet.grabber`). */
    grabberAccessibilityLabel?: string | null;
    /** Least popup width in points, where the theme draws a popup (its own 200 when left out). */
    minWidth?: number;
    /** A row with a `value` was chosen: one handler for the whole menu, the way UI SDK reports
     * `onAction(value)`. `details` says how (`reason: "none"`: `nsh/base` carries no reason for a
     * choice); a row's own `onSelect` still runs as the escape hatch. */
    onAction?: (value: string, details: ChangeDetails) => void;
    children?: JSX.Element;
  };

/**
 * The anchor of a menu opened at a point rather than on a control: a zero-size view the popup hangs
 * on, in place, or at `x`/`y` of a positioned parent when both are given. `nsh/base` anchors a menu
 * on an element and has no point of its own; this is that element, with nothing to see or press —
 * the menu's rows, surface and presses are still the library's.
 */
export type MenuAnchorProps = {
  /** The point it opens at, in the positioned parent's coordinates; without `y` too, the view is
   * 0×0 where it is laid out. */
  x?: number;
  /** The point's y, with `x`. */
  y?: number;
};

/**
 * What opens the menu: a button drawn by the trigger (a string is its label, and an `icon` with
 * no children a square icon button), or any other single element as the trigger itself (its
 * press, focus, hover and open state land on it, no view in between). An element child keeps its
 * own look and press, so the button props (`variant`, `size`, `icon`, `pending`, `disabled`,
 * `expanded`) do not reach it; `class`, `classList`, `style`, `testID` and the accessibility
 * props stay on it as given.
 */
export type MenuTriggerProps = Omit<ButtonProps, "children" | "size"> & {
  /** The button's size, for its string child or its icon-only square (`sm` … `lg` match
   * `IconButton`'s heights). Default `md`. It follows a later change: another `size` draws
   * the trigger of that kind.
   * @default "md"
   */
  size?: ButtonSize;
  /** The string child's button (or, for an icon with no children, `accessibilityLabel` names
   * it), or the trigger element itself. */
  children?: string | JSX.Element;
};

/**
 * A menu row: a string child is its label (`menuItemLabel`), anything else is drawn as given.
 * `destructive` (from `nsh/base`, which also puts `data-destructive` on the row) inks the
 * label, its note and its icon in the danger tone.
 */
export type MenuItemProps = Omit<
  BaseMenuItemProps,
  | "children"
  | "onSelect"
  | "checked"
  | "checkedStyle"
  | "role"
  | "indicator"
  | "indicatorClass"
  | "indicatorStyle"
> & {
  /** The user chose the row: `details` says how (`reason: "none"`: `nsh/base` carries no reason
   * for a choice). A row that keeps the menu open says so with `closeOnSelect={false}`. */
  onSelect?: (details: ChangeDetails) => void;
  /** A string is the label; anything else is drawn as given. A string label is also the
   * row's name for screen readers, unless `accessibilityLabel` says otherwise. */
  children?: string | JSX.Element;
  /** The label starts where a checkable row's does, so a plain row lines up with the checkable
   * rows of its menu (shadcn's `inset`). */
  inset?: boolean;
  /** An icon before the label, in `menuItemGlyph`'s size and ink: a lucide `IconNode`, or an
   * image source, such as a set's SVG `data:` URI. Drawn for a string label or none; custom
   * children are drawn as given. */
  icon?: IconSource;
  /** A second line under a string label, in `menuItemNote`'s type and color, the column as wide
   * as the row's free width; custom children keep their own layout. */
  description?: string;
  /** What this row reports to the menu's `onAction` when chosen: the row's identity in its menu. */
  value?: string;
  /** The command this row runs, in the app's keymap. Its key binding, as this platform writes it
   * (`keymap.label(keymap.keystrokesFor(command)[0])`), shows as the row's shortcut. Unbound shows
   * nothing; `shortcut` wins when both are given. */
  command?: string;
  /** The shortcut shown at the row's trailing edge, written once for every platform as `mod+shift+p`.
   * It takes precedence over `command`. */
  shortcut?: string;
};

/** What a checkbox row's `checked` changed by: a press on the row itself. */
export type MenuCheckboxChangeReason = "itemPress";

/** A row with a checkbox: the row toggles it, and the mark is the row's. */
export type MenuCheckboxItemProps = Omit<MenuItemProps, "checked"> & {
  /** Checked, from the app. The row still toggles what it shows and reports through
   * `onCheckedChange`; the app's value is what is drawn. */
  checked?: boolean | null;
  /** Checked at first, while `checked` is not set. */
  defaultChecked?: boolean;
  /** Its `checked` changed: a press on the row toggled it. */
  onCheckedChange?: (checked: boolean, details: ChangeDetails<MenuCheckboxChangeReason>) => void;
};

/** What a radio item's `value` changed by: a press on the item itself. */
export type MenuRadioChangeReason = "itemPress";

/** A group of choices, `group` and `menuitemradio` rows: one `value` is chosen. */
export type MenuRadioGroupProps = Omit<ViewProps, "children"> & {
  /** The chosen `value`, from the app. */
  value?: string | null;
  /** Chosen at first, while `value` is not set. */
  defaultValue?: string;
  /** A choice was pressed: `value` is the one chosen. */
  onValueChange?: (value: string, details: ChangeDetails<MenuRadioChangeReason>) => void;
  /** A title for the group: drawn as `MenuGroupLabel` and the group's name for screen readers. */
  label?: string;
  children?: JSX.Element;
};

/** One choice of a group, `menuitemradio`: a dot when it is the choice. */
export type MenuRadioItemProps = Omit<MenuItemProps, "checked" | "role"> & {
  /** Its value in the group around it: checked while the group's `value` is this. */
  value: string;
  /** Checked, for a radio with no group around it. */
  checked?: boolean | null;
};

/** A group of rows: `nsh/base` has no group part, so this is the library's own view, `group` to
 * screen readers so its rows are announced as one set. */
export type MenuGroupProps = Omit<ViewProps, "children"> & {
  /** A title for the group: drawn as `MenuGroupLabel` and the group's name for screen readers. */
  label?: string;
  children?: JSX.Element;
};

/** A hairline between rows (`menuSeparator`). */
export type MenuSeparatorProps = BaseMenuSeparatorProps;

/** A shortcut shown at a row's trailing edge (`menuItemNote`); anything but a string is drawn as given. */
export type MenuShortcutProps = Omit<ViewProps, "children" | "style"> & {
  /** The keys as one spelling for every platform, `mod+shift+p`: `mod` is ⌘ on Apple's platforms and
   * `Ctrl` elsewhere, and `shift`/`alt`/`ctrl` follow the same rule. */
  shortcut?: string;
  /** The command whose key binding is shown, from the app's keymap, as `keymap.label` writes it.
   * Unbound shows nothing; `shortcut` wins when both are given. */
  command?: string;
  /** Text drawn as it is (an element too, keeping its own layout), where the platform's spelling is
   * not the point. */
  children?: string | JSX.Element;
  /** The note's own style. A shortcut is type: a `TextStyle` is a `ViewStyle`, so an element child takes the same. */
  style?: StyleProp<TextStyle>;
};

/**
 * The root of a nested menu: it holds the submenu's trigger, its label and its disabled state. It
 * draws no view of its own, so it takes no view props: its row is `MenuSubTrigger`, its popup
 * `MenuSubContent`.
 */
export type MenuSubProps = {
  children?: JSX.Element;
  disabled?: boolean;
};

/**
 * The row that opens a submenu: a string child is the label, anything else is drawn as given —
 * both in the trigger's row, with its chevron at the end. A touch screen's sheet opens with a
 * back row named after a string child (`MenuSubContent`'s `back`).
 */
export type MenuSubTriggerProps = Omit<ViewProps, "children"> & {
  children?: string | JSX.Element;
  /** An icon before the label. */
  leading?: JSX.Element;
  /** No press: a `MenuSub`'s own `disabled` stands when this is left out. */
  disabled?: boolean;
  /** The label starts where a checkable row's does (shadcn's `inset`). */
  inset?: boolean;
};

/** The nested menu's popup: `nsh/base`'s Submenu, with the trigger `MenuSubTrigger` sets; on a touch screen its sheet opens with a back row (`back`). `sideOffset` is the gap between the row and its submenu (`nsh/base`'s `offset`). */
export type MenuSubContentProps = Omit<BaseSubmenuProps, "trigger" | "children" | "offset"> & {
  /** The gap between the row and its submenu. */
  sideOffset?: number;
  children?: JSX.Element;
};

/**
 * The menu the platform shows itself: on iOS the system's pull-down menu (a `UIMenu`, Liquid Glass
 * on iOS 26 and later) over the content, on a desktop the pointer's context menu — its placement,
 * motion, checks, submenus, sections and destructive items are the platform's. The app hands over
 * the items as data and hears the choice (`onSelect`) — the same data `ContextMenu` takes. Android
 * and the web have no system menu for a view: there the content shows and opens nothing, so a menu
 * of this library's (`Menu`) is what those platforms draw.
 *
 * shadcn has no counterpart: a web menu is always the app's own drawing (shadcn's
 * `DropdownMenu`), and this is `nsh/base`'s [`MenuButton`](https://nsh.dev/elements/menu-button).
 * A string child is a button's label, in `buttonLook`'s look of `variant` and `size`; anything
 * else is the app's own content, drawn as given (a chip, a row of an icon and a value).
 */
export type MenuButtonProps = Omit<BaseMenuButtonProps, "children" | "onSelect"> & {
  /** The row the user chose, from `items`: its id; `details` says how (`reason: "none"`: the
   * platform's menu and `nsh/base` carry no reason for a choice). */
  onSelect?: (id: string, details: ChangeDetails) => void;
  /** The look a string child wears; default `ghost`, a bare row that shows its fill under the pointer.
   * @default "ghost"
   */
  variant?: ButtonVariant;
  /** Default `md`.
   * @default "md"
   */
  size?: ButtonSize;
  /** A string is a button's label; anything else is the app's own content. */
  children?: string | JSX.Element;
};

/** A group's title in a menu: not an item, nothing to press; 11 points semibold with a pointer, 13 on a touch screen, quiet. */
export function MenuGroupLabel(props: MenuGroupLabelProps) {
  const [, rest] = split(props, ["children", "inset", "class", "style"]);
  return (
    <Text
      {...rest}
      class={joinClass(
        joinClass("text-muted-foreground", weightClass(font.weight("title"))),
        props.class,
      )}
      style={[
        {
          // density: NSH Gallery's group heading, 11 with a pointer and 13 on touch; no type role has either.
          fontSize: pointer ? 11 : 13,
          paddingHorizontal: itemSpacing.pad,
          ...(props.inset ? { paddingStart: itemSpacing.pad + markRoom() } : {}),
          // 6 points down from the group above it, 2 up from its own rows.
          paddingTop: 6,
          paddingBottom: 2,
        },
        props.style ?? null,
      ]}
    >
      {props.children}
    </Text>
  );
}

/**
 * The row that opens a submenu (a `Submenu`'s `trigger`): `menuItemLook`'s
 * row, `leading` (an icon) before the label and a quiet chevron at its end;
 * disabled, 35%. `style` goes over the row's own, and every other view prop
 * with it. A string child is the label; anything else is drawn as given,
 * still before the chevron, so a row of the app's own (an icon, a title, a
 * value) keeps the chevron too.
 */
function SubmenuTriggerRow(props: MenuSubTriggerProps) {
  const [, rest] = split(props, ["children", "leading", "disabled", "inset", "style"]);
  return (
    <SubmenuTriggerFrame
      {...rest}
      disabled={props.disabled}
      inset={props.inset}
      style={props.style}
    >
      {props.leading}
      {(() => {
        // Read once, here where the label is drawn (`marker.tsx` reads in the same shape).
        const kids = props.children;
        if (kids == null) return null;
        return typeof kids === "string" ? (
          <AsText style={menuItemLabel()}>{kids}</AsText>
        ) : (
          <View style={{ flexGrow: 1, flexShrink: 1 }}>{kids}</View>
        );
      })()}
      <Icon
        icon={ChevronRight}
        size={submenuChevron}
        tint={colors.mutedForeground}
        class={currentRowInk("tintColor")}
      />
    </SubmenuTriggerFrame>
  );
}

/** The row a touch screen's sheet shows above a submenu's items to go back (a `Submenu`'s `back`): a back chevron and the submenu's label in the accent. */
function SubmenuBackRow(props: Omit<ViewProps, "children"> & { label: string }) {
  const [, rest] = split(props, ["label", "class", "style"]);
  const look = menuItemLook({ style: { gap: 6 } });
  return (
    <View
      {...rest}
      class={joinClass(look.class, props.class)}
      activeStyle={[look.activeStyle, props.activeStyle ?? null]}
      style={[look.style, props.style ?? null]}
    >
      <Icon icon={ChevronLeft} size={14} tint={colors.primaryInk} />
      <Text
        class={joinClass("text-primary-ink", weightClass(font.weight("title")))}
        style={{ fontSize: menuItemSize.font }}
      >
        {props.label}
      </Text>
    </View>
  );
}

/** Composition root: owns the open state the parts below read. */
export function Menu(props: MenuProps) {
  const state = createOpenState<OpenChangeReason>({
    get open() {
      return props.open;
    },
    defaultOpen: props.defaultOpen,
    onOpenChange: props.onOpenChange,
  });
  const triggerSlot = createSlot<JSX.Element>();
  return (
    <MenuContext.Provider
      value={{
        ...state,
        trigger: triggerSlot,
        get onOpen() {
          return props.onOpen;
        },
        get onClose() {
          return props.onClose;
        },
        get onCancel() {
          return props.onCancel;
        },
      }}
    >
      {props.children}
    </MenuContext.Provider>
  );
}

/** Opens the menu: a button the trigger draws, or the element itself for any other element. Base
 * toggles on press. */
export function MenuTrigger(props: MenuTriggerProps) {
  const ctx = useMenu();
  // The trigger is the element `popupTriggerButton` builds: a button of its own, or the child itself.
  ctx.trigger.set(popupTriggerButton(props, () => ctx.open()));
  // No layout node: a zero-size view would still take a flex `gap` in a row of triggers.
  return null;
}

/** The anchor of a menu opened at a point: an empty view, placed where the popup should open. */
export function MenuAnchor(props: MenuAnchorProps = {}) {
  const ctx = useMenu();
  const placed = props.x !== undefined && props.y !== undefined;
  ctx.trigger.set(
    placed ? (
      <View style={{ position: "absolute", start: props.x, top: props.y, width: 0, height: 0 }} />
    ) : (
      <View style={{ width: 0, height: 0 }} />
    ),
  );
  return null;
}

/** The popup surface of the menu. */
export function MenuContent(props: MenuContentProps) {
  const ctx = useMenu();
  const [, rest] = split(props, [
    "children",
    "class",
    "onAction",
    "popupStyle",
    "backdropStyle",
    "popupStartingStyle",
    "side",
    "align",
    "sideOffset",
    "collisionPadding",
    "minWidth",
  ]);
  const chrome = menuPopup({
    get side() {
      return props.side ?? "bottom";
    },
    get minWidth() {
      return props.minWidth;
    },
    get presentation() {
      return props.presentation;
    },
  });
  return (
    <BaseMenu
      {...rest}
      open={ctx.open()}
      trigger={ctx.trigger.get() ?? <View />}
      placement={props.side ?? "bottom"}
      align={props.align ?? "start"}
      offset={props.sideOffset ?? 4}
      margin={props.collisionPadding}
      onOpenChange={({ open, reason }) => ctx.setOpen(open, { reason, source: inputSource() })}
      onOpen={ctx.onOpen}
      onClose={ctx.onClose}
      onCancel={ctx.onCancel}
      popupClass={joinClass(props.popupClass, props.class)}
      popupStyle={[chrome.popupStyle, props.popupStyle ?? null]}
      popupMacos={props.popupMacos ?? chrome.popupMacos}
      popupWindows={props.popupWindows ?? chrome.popupWindows}
      backdropStyle={[chrome.backdropStyle, props.backdropStyle ?? null]}
      popupStartingStyle={
        props.popupStartingStyle !== undefined
          ? props.popupStartingStyle
          : chrome.popupStartingStyle
      }
      closeOnPressOutside={props.closeOnPressOutside ?? true}
      grabber={props.grabber ?? !menuPresentsPopup(props.presentation)}
      grabberStyle={props.grabberStyle ?? sheetGrabber()}
      grabberAccessibilityLabel={props.grabberAccessibilityLabel ?? t("ui.sheet.grabber")}
    >
      <MenuActionContext.Provider
        // Read where a row is pressed, not where the menu was written.
        value={(value, details) => props.onAction?.(value, details)}
      >
        <PopupChildren open={ctx.open()}>{props.children}</PopupChildren>
      </MenuActionContext.Provider>
    </BaseMenu>
  );
}

/** One row: highlight while hovered or focused, pressed fill, dimmed when disabled. */
export function MenuItem(props: MenuItemProps) {
  return <MenuRow {...props} />;
}

/** What a checkable row adds to a plain one: its `checked`, its role, and the mark that says so. */
type MenuRowProps = MenuItemProps & {
  /** The row is checked: the base marks it, and `mark` draws it. */
  checked?: boolean | null;
  /** The mark a checked row draws: a check, or a dot for a radio. */
  mark?: "check" | "dot";
  /** The role of a checked row, when a mark does not say it (`menuitemradio`). */
  role?: BaseMenuItemProps["role"];
};

/** The row every item part draws; a choice's `checked`, `mark` and `role` ride along. */
function MenuRow(props: MenuRowProps) {
  // `destructive` stays in `rest`: it is the base's, which also puts `data-destructive` on the row.
  const [, rest] = split(props, [
    "children",
    "inset",
    "icon",
    "description",
    "checked",
    "mark",
    "role",
    "value",
    "class",
    "style",
    "hoverStyle",
    "focusStyle",
    "activeStyle",
    "disabledStyle",
    "onSelect",
    "command",
    "shortcut",
  ]);
  const look = menuItemLook({ inset: props.inset });
  // The content the row is in, when there is one: `MenuButton`'s rows are not in one.
  const action = MenuActionContext();
  return (
    <BaseMenuItem
      {...rest}
      role={props.role}
      checked={props.checked}
      onSelect={() => {
        props.onSelect?.(baseChange());
        // A row with a `value` reports to its content's one handler, as UI SDK's `onAction` does.
        if (props.value !== undefined) action?.(props.value, baseChange());
      }}
      // Read where the item is made: an item can become checkable, and its mark follows the value.
      indicatorClass={props.checked != null ? menuIndicator : undefined}
      indicator={
        props.checked != null && props.mark ? (
          <MenuMark kind={props.mark} size={menuItemSize.icon} tint={colors.primaryLine} />
        ) : undefined
      }
      class={joinClass(look.class, props.class)}
      style={[look.style, props.style ?? null]}
      // `nsh` ranks the states itself: `disabledStyle` wins and the others do not apply while
      // disabled, so they stay whole here. The look's focus and disabled appearances are
      // classes; an app's own style props still come over them.
      hoverStyle={[look.hoverStyle, props.hoverStyle ?? null]}
      focusStyle={props.focusStyle}
      activeStyle={[look.activeStyle, props.activeStyle ?? null]}
      disabledStyle={props.disabledStyle}
    >
      {menuItemContent(props)}
    </BaseMenuItem>
  );
}

/**
 * What a row draws: a string label (or none) with an `icon` or a `description` becomes the icon and
 * a column of `menuItemLabel` over `menuItemNote`; anything else is the label's text, as before.
 *
 * The item's own look already lays its children out in a row with `ROW_GAP`, so the column only
 * takes the free width (`flex: 1`, `minWidth: 0`): a long description cannot widen the popup.
 */
function menuItemContent(props: MenuItemProps) {
  // Read once, here where the content is drawn (`MenuShortcut` reads in the same shape).
  const kids = props.children;
  const destructive = { destructive: props.destructive };
  const hasShortcut =
    props.shortcut !== undefined ||
    (props.command !== undefined && menuShortcutText({ command: props.command }) !== undefined);
  const shortcut = hasShortcut ? (
    <MenuShortcut shortcut={props.shortcut} command={props.command} />
  ) : null;
  if (
    !(typeof kids === "string" || kids == null) ||
    (!props.icon && props.description === undefined)
  ) {
    return (
      <>
        <AsText style={menuItemLabel()}>{kids}</AsText>
        {shortcut}
      </>
    );
  }
  return (
    <>
      {props.icon
        ? (() => {
            // Read once, here where the icon is drawn (`MenuShortcut` reads in the same shape).
            const glyph = menuItemGlyph(destructive);
            return (
              <Icon
                icon={props.icon}
                {...glyph}
                class={joinClass(glyph.class, tintClass(props.class))}
              />
            );
          })()
        : null}
      <View style={{ flex: 1, minWidth: 0 }}>
        <Text style={menuItemLabel()}>{kids}</Text>
        {props.description
          ? (() => {
              // Read once, here where the note is drawn (`MenuShortcut` reads in the same shape).
              const note = menuItemNote(destructive);
              return (
                <Text class={note.class} style={note.style}>
                  {props.description}
                </Text>
              );
            })()
          : null}
      </View>
      {shortcut}
    </>
  );
}

/** A menu row that toggles itself, draws its own check, and reports the new state. */
export function MenuCheckboxItem(props: MenuCheckboxItemProps) {
  const state = createControllable<boolean, MenuCheckboxChangeReason>({
    get value() {
      return props.checked ?? undefined;
    },
    defaultValue: props.defaultChecked ?? false,
    onValueChange: props.onCheckedChange,
  });
  const [, rest] = split(props, ["checked", "defaultChecked", "onCheckedChange", "onSelect"]);
  return (
    <MenuRow
      {...rest}
      checked={state.value()}
      mark="check"
      onSelect={() => {
        state.setValue(!state.value(), { reason: "itemPress", source: inputSource() });
        props.onSelect?.(baseChange());
      }}
    />
  );
}

/** A menu row that is one choice of the group around it; without a group it takes `checked`. */
export function MenuRadioItem(props: MenuRadioItemProps) {
  const group = MenuRadioContext();
  const [, rest] = split(props, ["checked", "onSelect"]);
  return (
    <MenuRow
      {...rest}
      checked={group ? group.value() === props.value : Boolean(props.checked)}
      role="menuitemradio"
      mark="dot"
      onSelect={() => {
        group?.setValue(props.value, { reason: "itemPress", source: inputSource() });
        props.onSelect?.(baseChange());
      }}
    />
  );
}

/** The choices of a group: one `value` among them, and the group is its rows' name. */
export function MenuRadioGroup(props: MenuRadioGroupProps) {
  const state = createControllable<string | null, MenuRadioChangeReason>({
    get value() {
      return props.value ?? undefined;
    },
    defaultValue: props.defaultValue ?? null,
    onValueChange: (value, details) => {
      // A group only ever changes to the value of a pressed row: nothing clears the choice.
      if (value !== null) props.onValueChange?.(value, details);
    },
  });
  const [, rest] = split(props, ["value", "defaultValue", "onValueChange", "label", "children"]);
  return (
    <MenuGroup
      {...rest}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      style={props.style}
    >
      <MenuRadioContext.Provider value={state}>{props.children}</MenuRadioContext.Provider>
    </MenuGroup>
  );
}

/** Groups related rows; `label` titles the group for the eye and for screen readers. */
export function MenuGroup(props: MenuGroupProps) {
  const [, rest] = split(props, ["label", "children", "accessibilityLabel", "style"]);
  return (
    <View
      {...rest}
      role="group"
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      style={props.style}
    >
      {props.label !== undefined ? <MenuGroupLabel>{props.label}</MenuGroupLabel> : null}
      {props.children}
    </View>
  );
}

/** A hairline between groups. */
export function MenuSeparator(props: MenuSeparatorProps = {}) {
  const [, rest] = split(props, ["class", "style"]);
  const look = () => menuSeparator();
  return (
    <BaseMenuSeparator
      {...rest}
      class={joinClass(look().class, props.class)}
      style={[look().rest, props.style ?? null]}
    />
  );
}

/** The shortcut shown at a row's trailing edge: `shortcut` written once for every platform, or a
 * child drawn as it is. */
export function MenuShortcut(props: MenuShortcutProps) {
  const [, rest] = split(props, ["shortcut", "command", "children", "class", "style"]);
  const note = menuItemNote();
  return (
    <>
      {(() => {
        // Read once, here where the shortcut is drawn (`marker.tsx` reads in the same shape): a
        // string is the note, anything else keeps its own layout.
        const kids = menuShortcutText(props) ?? props.children;
        if (typeof kids !== "string" && kids != null) {
          return (
            <View
              {...rest}
              class={props.class}
              style={[{ marginStart: "auto" }, props.style ?? null]}
            >
              {kids}
            </View>
          );
        }
        return (
          <Text
            {...rest}
            class={joinClass(note.class, props.class)}
            style={[note.style, { marginStart: "auto" }, props.style ?? null]}
          >
            {kids}
          </Text>
        );
      })()}
    </>
  );
}

/** The root of a submenu. */
export function MenuSub(props: MenuSubProps) {
  const triggerSlot = createSlot<JSX.Element>();
  const label: { read: () => string | undefined } = { read: () => undefined };
  return (
    <SubContext.Provider
      value={{
        trigger: triggerSlot,
        label,
        get disabled() {
          return props.disabled;
        },
      }}
    >
      {props.children}
    </SubContext.Provider>
  );
}

/** The row that opens a submenu. */
export function MenuSubTrigger(props: MenuSubTriggerProps) {
  const ctx = SubContext();
  if (!ctx) throw new Error("MenuSubTrigger must be used within <MenuSub>");
  // The trigger is an element, as an app hands one to `nsh/base` (`trigger={<View …>}`, the shape
  // upstream's demos use): built once, here, and placed by the submenu without building it again
  // on every layout. Its row is the same whichever children it draws — a string label or the app's
  // own — so both keep the chevron that says a submenu opens. A plain string is what the touch
  // screen's back row takes; it re-reads the child so it follows a changing label.
  const disabled = Boolean(props.disabled ?? ctx.disabled);
  const kids = computed(() => props.children);
  const [, rest] = split(props, ["children"]);
  ctx.label.read = () => {
    const value = kids();
    return typeof value === "string" ? value : undefined;
  };
  ctx.trigger.set(
    <SubmenuTriggerRow {...rest} disabled={disabled}>
      {kids()}
    </SubmenuTriggerRow>,
  );
  return null;
}

/** The popup of a submenu. On a touch screen a string trigger becomes the back row. */
export function MenuSubContent(props: MenuSubContentProps) {
  const ctx = SubContext();
  if (!ctx) throw new Error("MenuSubContent must be used within <MenuSub>");
  const [, rest] = split(props, ["children", "disabled", "back", "sideOffset"]);
  const trigger = ctx.trigger.get() ?? <View />;
  const readName = () => ctx.label.read();
  const name = readName();
  const back =
    props.back !== undefined ? (
      props.back
    ) : !pointer && name ? (
      <SubmenuBackRow label={readName() ?? name} />
    ) : undefined;
  return (
    <BaseSubmenu
      {...rest}
      disabled={props.disabled ?? ctx.disabled}
      trigger={trigger}
      back={back}
      offset={props.sideOffset}
    >
      {props.children}
    </BaseSubmenu>
  );
}

/** Content that opens the platform's own menu: `nsh/base`'s `MenuButton`, with a string child drawn as a button. */
export function MenuButton(props: MenuButtonProps) {
  const [, rest] = split(props, ["variant", "size", "children", "onSelect"]);
  // The host is `nsh/base`'s: it takes the presses (the system's button covers the content on
  // iOS), so a string child is drawn, not a `Button` — one pressable inside another would swallow
  // the press on a desktop, where the host itself is the pressable.
  const variant = () => props.variant ?? "ghost";
  const options = { size: () => props.size, disabled: () => props.disabled };
  const look = buttonLook(variant, options);
  return (
    <BaseMenuButton {...rest} onSelect={({ id }) => props.onSelect?.(id, baseChange())}>
      {(() => {
        // Read once, here where the content is drawn (`marker.tsx` reads in the same shape).
        const kids = props.children;
        return typeof kids === "string" ? (
          <View
            class={look.class}
            style={look.style}
            hoverStyle={look.hoverStyle}
            activeStyle={look.activeStyle}
            focusVisibleStyle={look.focusVisibleStyle}
          >
            <AsText style={buttonLabel(options)}>{kids}</AsText>
          </View>
        ) : (
          kids
        );
      })()}
    </BaseMenuButton>
  );
}

// Shared menu primitives

/**
 * A menu row's least height and type, from the theme in use: the height step under a row
 * (`controlHeight.md`), the label a type role (`body`), a note the next one down (`detail`), a
 * leading icon the theme's middle icon.
 */
export const menuItemSize: MenuItemDimensions = {
  get height() {
    return controlHeight.md;
  },
  get font() {
    return font.size("body");
  },
  get note() {
    return font.size("detail");
  },
  get icon() {
    return iconSize.md;
  },
};

/** A row under the pointer or the keyboard (`hoverStyle`, `focusStyle`): the wash every popup's
 * row takes (`list.option.highlight`), so a menu and a select light alike. */
export const menuHighlight = (): ViewStyle => ({
  backgroundColor: control("list").option.highlight,
});

/**
 * A menu row's props (spread them on `nsh/base`'s `MenuItem`, or on a
 * `Submenu`'s trigger): a row 8 points apart, at least the height step under a row
 * (`menuItemSize`), its text the theme's
 * `pad` in from its fill, its corners concentric with the popup's (`itemRadius`). A row grows to
 * its content: a note on a line under its label (`menuItemNote`) takes the room it needs, and
 * the rows keep `rowVerticalPad` apart. Under the pointer and under the keyboard alike it takes
 * the pointer wash (`menuHighlight`), so arrow keys show where
 * they are; pressed, a shade deeper; disabled, `feedback.disabled.contentOpacity`. Its fill,
 * corner, ink and opacity in every
 * state, the hover and press ones too, are `class` (the row's text color, its `focus:` wash, its `disabled:` fade, and
 * `data-destructive:text-destructive` when it is destructive), so an app's `class` overrides
 * them; the rest is style. Its label takes `menuItemLabel`, a note `menuItemNote`, an icon
 * `menuItemGlyph`.
 */
export function menuItemLook(o?: MenuItemLookOptions) {
  return menuRowLook(o, feedback.disabled.contentOpacity);
}

/** A row's props with the fade it takes while disabled: an item dims to `contentOpacity`, a submenu's trigger to `triggerOpacity`. */
function menuRowLook(o: MenuItemLookOptions | undefined, fade: number) {
  const row = lookClasses(menuRow(o));
  // The popup's ink while the row rests, and the ink paired with whichever wash the row takes
  // while the pointer or the keys are on it (a pair only where a theme paints that wash with solid
  // `primary` or `accent`).
  const current = (state: "focus" | "hover") => [
    fillInkClass(control("list").option.highlightInk, state),
    lookClasses(menuHighlight(), state).class,
  ];
  // On solid `primary` the row takes its fill from the focus alone, which follows the pointer too:
  // its content turns with it (`currentRowInk`), and one row at a time is lit. The danger tone
  // gives way to the fill's ink there.
  const states = () => {
    const { contentInk } = control("list").option;
    if (contentInk === null) return [...current("focus"), ...current("hover")];
    return [
      ...current("focus"),
      `data-destructive:${lookClasses({ color: contentInk }, "focus").class}`,
    ];
  };
  return {
    get class(): string {
      return [
        `${popupRowGroup} text-popover-foreground data-destructive:text-destructive`,
        row.class,
        ...states(),
        lookClasses(menuPressed(), "active").class,
        lookClasses({ opacity: fade }, "disabled").class,
      ]
        .filter(Boolean)
        .join(" ");
    },
    get style(): ViewStyle {
      return row.rest ?? {};
    },
    get hoverStyle(): ViewStyle | undefined {
      return lookClasses(menuHighlight()).rest;
    },
    get activeStyle(): ViewStyle | undefined {
      return lookClasses(menuPressed()).rest;
    },
  };
}

/** A menu row at rest, in style: what `menuItemLook` splits into classes and the rest. */
function menuRow(o?: MenuItemLookOptions): ViewStyle {
  return {
    flexDirection: "row",
    alignItems: "center",
    gap: ROW_GAP,
    minHeight: menuItemSize.height,
    paddingVertical: rowVerticalPad(),
    paddingHorizontal: itemSpacing.pad,
    ...(o?.inset ? { paddingStart: itemSpacing.pad + markRoom() } : {}),
    ...rounded(itemRadius()),
    ...o?.style,
  };
}

/** A menu row's label: the theme's `body` type role, on one line, taking the row's free width.
 * Its ink is the row's (`menuItemLook`'s `text-popover-foreground`, or the danger tone on a
 * destructive row), so an app's `text-…` class on the row reaches it. */
export function menuItemLabel(): TextStyle {
  return {
    numberOfLines: 1,
    flexGrow: 1,
    flexShrink: 0,
    fontSize: menuItemSize.font,
  };
}

/** A menu row's note at its trailing edge (a shortcut, a value): the theme's `detail` type role, quiet (the danger tone on a destructive row), its ink a `class` an app's own reaches and the rest style. */
export function menuItemNote(o?: MenuItemTextOptions): { class: string; style: TextStyle } {
  return {
    class:
      joinClass(
        o?.destructive ? "text-destructive" : "text-muted-foreground",
        currentRowInk("color"),
      ) ?? "",
    style: { fontSize: menuItemSize.note },
  };
}

/** A menu row's leading icon (`<Icon {...menuItemGlyph()} />`): the theme's middle icon, muted (the danger tone for a destructive item), in the highlight's ink where the current row is
 * solid `primary`. */
export function menuItemGlyph(o?: MenuItemTextOptions) {
  return {
    get class() {
      return currentRowInk("tintColor");
    },
    size: menuItemSize.icon,
    get tint() {
      return o?.destructive ? colors.destructive : colors.mutedForeground;
    },
  };
}

/**
 * What a menu takes besides its items (spread it on a `Menu` or a
 * `ContextMenu`; its submenus' popups take the same): as a popup
 * (`menuIsPopup`) the popup surface every menu shares (`popupSurface`), at
 * least `minWidth` across, coming in from the trigger's `side`
 * (`popInStyles`: the theme's `popoverEnter` preset); as
 * a sheet the one that slides up, on the `modal` layer (`resolveSurface({ layer: "modal" })`):
 * its edge and shadow, with the top corners on the modal radius and 8 points
 * under its rows, above the home indicator
 * (`env(safe-area-inset-bottom)`); the scrim behind the sheet. The
 * surface is the popup's own box: `nsh/base` holds it to the room on its
 * side and scrolls the items inside it, so its edges and shadow stay put.
 * Its values are getters, so they follow the appearance.
 */
export function menuPopup(o?: MenuPopupOptions) {
  const popup = () => menuPresentsPopup(o?.presentation);
  return {
    get popupStyle(): ViewStyle {
      if (popup()) {
        return {
          ...popupSurface(),
          ...listPadding(),
          minWidth: o?.minWidth ?? 200,
          ...popInStyles(o?.side).style,
        };
      }
      const modal = popupHost(resolveSurface({ layer: "modal", host: "popup" })).style;
      return {
        ...modal,
        // The sheet leaves the window at three sides: only its top edge is drawn, the same edge the
        // modal surface gives a dialog (`surfaceBorderWidth`, 0 for a clear edge).
        borderTopWidth: surfaceBorderWidth(modal.borderColor as string | undefined),
        borderTopLeftRadius: shape.modal,
        borderTopRightRadius: shape.modal,
        ...cornerCurve,
        ...listPadding(),
        // The same top band as `Sheet`: room for the grabber below the rounded corners and space
        // above the first row.
        ...sheetTopBand(),
        // Above the home indicator, which the sheet's rows keep clear of.
        paddingBottom: "calc(env(safe-area-inset-bottom) + 8px)",
      };
    },
    get popupStartingStyle(): ViewStyle | undefined {
      return popup() ? popInStyles(o?.side).starting : undefined;
    },
    get backdropStyle(): ViewStyle {
      return backdrop();
    },
    get popupMacos() {
      return popupHost(resolveSurface({ layer: popup() ? "popover" : "modal", host: "popup" }))
        .popupMacos;
    },
    get popupWindows() {
      return popupHost(resolveSurface({ layer: popup() ? "popover" : "modal", host: "popup" }))
        .popupWindows;
    },
  };
}

/** A separator between groups, drawn by `MenuSeparator` (the public part): the theme's divider line
 * (`colors.line`) at its hairline, the way `Separator` draws one. The colour is a class, so the
 * app's own `class` restyles the line; the geometry stays style. `Menubar` passes the same look to
 * the base bar's separators. */
export function menuSeparator() {
  return lookClasses({
    flexShrink: 0,
    backgroundColor: colors.line,
    height: stroke.hairline,
    marginTop: 4,
    marginBottom: 5,
    marginHorizontal: itemSpacing.inset,
  });
}

// Private helpers

/** The horizontal gap between a row's mark/icon, label and trailing note. */
const ROW_GAP = 8;

/** The room a checkable row's mark takes before its label: the mark and the row's gap. An `inset`
 * row starts its label that much further in, so it lines up with the checkable rows. */
const markRoom = () => menuItemSize.icon + ROW_GAP;

/** A row pressed (`activeStyle`): the theme's press wash over the highlight, and on a theme
 * without a surface wash, the ink a press lays on a bare row. */
const menuPressed = (): ViewStyle => {
  const { contentInk, highlight } = control("list").option;
  // A solid highlight dims under the press, as a list popup's row does: a wash over it would leave
  // its light content on a pale fill.
  if (contentInk !== null) {
    return {
      ...feedback.press("ghost").activeStyle,
      backgroundColor: highlight,
      opacity: feedback.passive.pressedOpacity,
    };
  }
  if (feedback.pressOverlay > 0) return feedback.press("surface").activeStyle;
  return feedback.press("ghost", { ink: "foreground" }).activeStyle;
};

/**
 * The side of a submenu row's chevron: 12 points with a pointer, 14 on a touch screen.
 *
 * density: NSH Gallery's chevron, 12 with a pointer and 14 on touch; `iconSize.sm` is 12/16 and
 * no step is 12/14.
 */
const submenuChevron = pointer ? 12 : 14;

/** A row's shortcut text: an explicit `shortcut` spelled for this platform, else the app's key
 * binding for `command` as `keymap.label` writes it. Undefined when there is nothing to show. */
function menuShortcutText(props: { shortcut?: string; command?: string }): string | undefined {
  if (props.shortcut !== undefined) return shortcutText(props.shortcut);
  if (props.command === undefined) return undefined;
  const keystroke = keymap.keystrokesFor(props.command)[0];
  return keystroke === undefined ? undefined : keymap.label(keystroke);
}

/** Whether this platform writes shortcuts in glyphs (⌘⇧P) rather than words (Ctrl+Shift+P). */
const applePlatform = platform.os === "macos" || platform.os === "ios";

/**
 * A shortcut's keys as this platform writes them: one spelling in the app (`mod+shift+p`), the glyphs
 * on Apple's platforms and the words elsewhere. An unknown key is drawn as it is written (one letter
 * upper-cased), so `mod+enter` reads ⌘⏎ and Ctrl+Enter.
 */
function shortcutText(spec: string): string {
  const parts = spec.split("+").filter((part) => part !== "");
  const key = parts.pop() ?? "";
  const words = parts.map((part) => {
    switch (part.toLowerCase()) {
      case "mod":
        return applePlatform ? "⌘" : "Ctrl";
      case "shift":
        return applePlatform ? "⇧" : "Shift";
      case "alt":
      case "option":
        return applePlatform ? "⌥" : "Alt";
      case "ctrl":
      case "control":
        return applePlatform ? "⌃" : "Ctrl";
      default:
        return part;
    }
  });
  const label = keyText(key);
  return applePlatform ? `${words.join("")}${label}` : [...words, label].join("+");
}

function keyText(key: string): string {
  switch (key.toLowerCase()) {
    case "enter":
    case "return":
      return applePlatform ? "⏎" : "Enter";
    case "backspace":
    case "delete":
      return applePlatform ? "⌫" : "Del";
    case "escape":
    case "esc":
      return applePlatform ? "⎋" : "Esc";
    case "tab":
      return applePlatform ? "⇥" : "Tab";
    case "space":
      return "Space";
    case "up":
      return "↑";
    case "down":
      return "↓";
    case "left":
      return "←";
    case "right":
      return "→";
    default:
      return key.length === 1 ? key.toUpperCase() : key;
  }
}

/** A submenu's row, whether `SubmenuTriggerRow` drew it or a `MenuSubTrigger`'s own
 * children: `menuItemLook`'s row and its states, dimmed while it takes no presses. */
function SubmenuTriggerFrame(
  props: Omit<ViewProps, "children"> & {
    disabled?: boolean;
    inset?: boolean;
    children?: JSX.Element;
  },
) {
  const [, rest] = split(props, ["disabled", "inset", "class", "style", "children"]);
  const look = menuRowLook({ inset: props.inset }, feedback.disabled.triggerOpacity);
  return (
    <View
      {...rest}
      // The row is the submenu's trigger: disabled it takes no presses, and `menuRowLook`'s fade
      // dims it deeper than an item (`nsh` leaves the pointer and keyboard styles off while
      // disabled).
      disabled={props.disabled}
      class={joinClass(look.class, props.class)}
      hoverStyle={[look.hoverStyle, props.hoverStyle ?? null]}
      focusStyle={props.focusStyle}
      activeStyle={[look.activeStyle, props.activeStyle ?? null]}
      disabledStyle={props.disabledStyle}
      style={[look.style, props.style ?? null]}
    >
      {props.children ?? <View />}
    </View>
  );
}

type MenuContextValue = OpenState<OpenChangeReason> & {
  trigger: Slot<JSX.Element>;
  onOpen?: () => void;
  onClose?: () => void;
  onCancel?: () => void;
};

const MenuContext = context<MenuContextValue | null>(null);

/** The group around radio items: its chosen `value`, and what a press on one chooses. */
const MenuRadioContext = context<ControllableState<string | null, MenuRadioChangeReason> | null>(
  null,
);

function useMenu() {
  const ctx = MenuContext();
  if (!ctx) throw new Error("Menu parts must be used within <Menu>");
  return ctx;
}

type SubContextValue = {
  trigger: Slot<JSX.Element>;
  label: { read: () => string | undefined };
  disabled?: boolean;
};
const SubContext = context<SubContextValue | null>(null);
