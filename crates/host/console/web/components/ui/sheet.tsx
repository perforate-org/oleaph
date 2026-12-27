// A panel from the window's edge for a task beside the page.

import type { JSX, Signal, StyleProp, TextProps, ViewProps, ViewStyle } from "nsh";
import {
  cleanup,
  computed,
  context,
  effect,
  keyboardFrame,
  safeArea,
  Scroll,
  signal,
  split,
  View,
  windowSize,
} from "nsh";
import {
  type OpenChangeReason,
  Sheet as BaseSheet,
  type SheetProps as BaseSheetProps,
} from "nsh/base";
import { t } from "nsh/i18n";

import { cornerCurve, resolveSurface, shape, surfaceBorderWidth } from "../../lib/ui/theme";
import { type ButtonProps, type ButtonSize, triggerAction } from "./button";
import { joinClass, lookClasses } from "../../lib/ui/look";
import {
  backdrop,
  dialogText,
  dialogTitle,
  keptWhileClosing,
  PopupChildren,
  sheetGrabber,
  sheetTopBand,
} from "../../lib/ui/popup";
import { type ChangeDetails, createOpenState, inputSource, type OpenState } from "../../lib/ui/state";
import {
  BODY_BLEED,
  flattened,
  MaterialBacking,
  surfaceHere,
  titleBarInset,
} from "../../lib/ui/surface-look";
import { AsText } from "../../lib/ui/utils";

/** A height the sheet rests at (`detents`, `detent`), from `nsh/base`. */
export type { SheetDetent } from "nsh/base";

/** The edge of the screen a sheet comes from. */
export type SheetSide = "bottom" | "top" | "left" | "right";

/** Why a sheet closed (`onOpenChange`'s `details.reason`): `nsh/base`'s `OpenChangeReason`, under this part's name, and the presses the parts make. */
export type SheetOpenChangeReason = OpenChangeReason | "triggerPress" | "closePress";

/** The root: it owns whether the sheet is open, and nothing of how it looks. It draws no view. */
export type SheetProps = {
  /** Controlled; leave it out and the root keeps the state (`defaultOpen`). */
  open?: boolean | null;
  defaultOpen?: boolean;
  children?: JSX.Element;
  onOpenChange?: (open: boolean, details: ChangeDetails<SheetOpenChangeReason>) => void;
  onOpen?: () => void;
  onClose?: () => void;
  onCancel?: () => void;
};

/**
 * The panel. Every prop of `nsh/base`'s Sheet passes through but the ones the root owns and the
 * ones the parts own; `class` and `style` are the panel's, over the look's.
 */
export type SheetContentProps = Omit<
  BaseSheetProps,
  | "open"
  | "onOpenChange"
  | "onOpen"
  | "onClose"
  | "onCancel"
  | "side"
  | "popupClass"
  | "popupStyle"
  | "footer"
  | "footerClass"
  | "footerStyle"
> & {
  /** The first control takes the keyboard focus once the panel is shown (default true; the base's
   * behavior). A sheet that opens for reading rather than typing can pass `false`. */
  autoFocus?: boolean;
  /** The grabber's classes, over the theme's sheet look. */
  grabberClass?: string | null;
  /** The grabber's inline style, over the theme's sheet look. */
  grabberStyle?: StyleProp<ViewStyle>;
  /** Decoration inside the grabber, above the scrolling items: acts as a drag handle for the
   * sheet's detents; the theme's look draws the pill by default. */
  grabberContent?: JSX.Element;
  /** The edge it comes from (default `bottom`).
   * @default "bottom"
   */
  side?: SheetSide;
  /** The body scrolls inside the panel, between the header and the footer, and a drag on it puts the
   * keyboard away (a form's fields come and go in a sheet: the body is where a finger lands to see
   * what is under it). Give `scroll={false}` for a body that fits, or one that scrolls itself.
   * @default true
   */
  scroll?: boolean;
  /** The panel's classes, over the look's (an app's fill or padding). */
  class?: string;
  /** The panel's style, over the look's. */
  style?: StyleProp<ViewStyle>;
  children?: JSX.Element;
};

/**
 * What opens the sheet: a string is a `Button`'s label, an `icon` with no children a square icon
 * button named by `accessibilityLabel`, anything else a pressable of its own. An element child
 * keeps its own look and press, so the button props (`variant`, `size`, `icon`, `pending`,
 * `disabled`, `expanded`) do not reach it; `class`, `classList`, `style`, `testID` and the
 * accessibility props land on whichever node the child is.
 */
export type SheetTriggerProps = Omit<ButtonProps, "children" | "size"> & {
  /** The button's size, for its string child or its icon-only square (`sm` … `lg` match
   * `IconButton`'s heights). */
  size?: ButtonSize;
  children?: string | JSX.Element;
};

/** What closes the sheet: as `SheetTrigger`; `onPress` runs before it closes. */
export type SheetCloseProps = SheetTriggerProps & {
  /** Runs before the sheet closes. */
  onPress?: () => void;
};

/** The heading block of a sheet: a title and its description, 2 points apart. It stays at the top of
 * the panel while the body scrolls under it. */
export type SheetHeaderProps = Omit<ViewProps, "children"> & {
  /** Drawn at the heading's trailing edge, level with the title: an edit button, a switch. */
  action?: JSX.Element;
  children?: JSX.Element;
};

/** The actions of a sheet, one under the other, each as wide as the panel, 8 points apart. It stays
 * at the bottom of the panel while the body scrolls above it. */
export type SheetFooterProps = Omit<ViewProps, "children"> & {
  children?: JSX.Element;
};

/**
 * A sheet's title, in `DialogTitle`'s type: 17 points with a pointer, 20 on a touch screen. A
 * string title also names the sheet's dialog for screen readers, unless `SheetContent` has an
 * `accessibilityLabel` of its own. An element child is drawn as given, so the text props do not
 * reach it. It reads as a heading (`role="header"` at `accessibilityLevel` 2, the panel being one
 * region of the window); a `role` or an `accessibilityLevel` the app gives wins.
 */
export type SheetTitleProps = Omit<TextProps, "children"> & {
  children?: string | JSX.Element;
};

/** A sheet's description, in `DialogDescription`'s type: the body size in the muted ink. An element child is drawn as given, so the text props do not reach it. */
export type SheetDescriptionProps = Omit<TextProps, "children"> & {
  children?: string | JSX.Element;
};

/** The root of a sheet's parts. */
export function Sheet(props: SheetProps) {
  const state = createOpenState<SheetOpenChangeReason>({
    get open() {
      return props.open;
    },
    defaultOpen: props.defaultOpen,
    onOpenChange: props.onOpenChange,
  });
  // What `SheetTitle` and `SheetDescription` leave for the panel's name and its reading after it:
  // they write these while the panel's children are made, and `SheetContent` reads them.
  const title = signal<string | null>(null);
  const description = signal<string | null>(null);
  // Where `SheetHeader` and `SheetFooter` leave their blocks: the panel draws them around the
  // scrolling body.
  const header = signal<JSX.Element | null>(null);
  const footer = signal<JSX.Element | null>(null);
  return (
    <SheetContext.Provider
      value={{
        ...state,
        title,
        setTitle: (next) => title.set(next),
        description,
        setDescription: (next) => description.set(next),
        header,
        setHeader: (next) => header.set(next),
        footer,
        setFooter: (next) => footer.set(next),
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
    </SheetContext.Provider>
  );
}

/** Opens the sheet, after its own `onPress`. */
export function SheetTrigger(props: SheetTriggerProps) {
  return sheetToggle(props, true, "triggerPress");
}

/** Closes the sheet, after its own `onPress`. */
export function SheetClose(props: SheetCloseProps) {
  return sheetToggle(props, false, "closePress");
}

function sheetToggle(
  props: SheetTriggerProps,
  open: boolean,
  reason: "triggerPress" | "closePress",
) {
  const ctx = useSheet();
  const press = () => {
    void props.onPress?.();
    ctx.setOpen(open, { reason, source: inputSource() });
  };
  return triggerAction(props, press, ctx.open);
}

/**
 * The panel that slides in from `side`, over the theme's scrim. Its heading (`SheetHeader`) and its
 * actions (`SheetFooter`) stay at its ends, and its body scrolls between them (`scroll`), a drag on
 * it putting the keyboard away. A bottom one shows the grabber `nsh/base` gives it when it has
 * `detents` to move between; give `grabber={false}` for a sheet the app drags by something of its
 * own. `closeOnSwipe` is `nsh/base`'s, off unless the app turns it on: the panel then closes on a
 * downward swipe, and no side follows a drag otherwise.
 */
export function SheetContent(props: SheetContentProps) {
  const ctx = useSheet();
  // The base's own slots the parts own stay out of what this part passes on: a sheet's footer is
  // `SheetFooter`, and its panel's class is `class`.
  const [, rest] = split(
    props as BaseSheetProps & SheetContentProps,
    [
      "side",
      "scroll",
      "children",
      "class",
      "style",
      "popupClass",
      "popupStyle",
      "footer",
      "footerClass",
      "footerStyle",
      "grabberClass",
      "grabberStyle",
      "grabberContent",
      "backdropClass",
      "backdropStyle",
    ] as const,
  );
  const side = () => props.side ?? "bottom";
  // The panel's and the grabber's looks as classes, read where each is drawn (a theme switch
  // re-reads them); the material, the shadow and the blur stay in the style.
  const modal = surfaceHere(() => resolveSurface({ layer: "modal" }));
  // The app's own fill replaces the theme's material.
  const ownFill = () =>
    flattened(props.style ?? null).backgroundColor !== undefined || hasFillClass(props.class);
  const material = () =>
    ownFill() || modal().materialMode === "opaque" || modal().material === null ? null : modal();
  // The base's panel takes no platform material: `MaterialBacking` draws it inside, and the panel
  // keeps its edge and its shadow over it.
  const panel = () => {
    const look = sheetPanel(side());
    return lookClasses(
      material() === null
        ? look
        : { ...look, backgroundColor: undefined, backdropFilter: undefined },
    );
  };
  const grabber = () => lookClasses(sheetGrabber());
  cleanup(() => {
    ctx.setTitle(null);
    ctx.setDescription(null);
  });
  const footer = keptWhileClosing(ctx.open, () => ctx.footer());
  // `scroll={false}` draws the children as given: the body is the app's own.
  const Body = props.scroll === false ? Unscrolled : Scroll;
  return (
    <BaseSheet
      {...rest}
      side={side()}
      grabber={props.grabber ?? (props.detents !== undefined && side() === "bottom")}
      grabberAccessibilityLabel={props.grabberAccessibilityLabel ?? t("ui.sheet.grabber")}
      grabberClass={joinClass(grabber().class, props.grabberClass)}
      grabberStyle={[grabber().rest, props.grabberStyle ?? null]}
      grabberContent={props.grabberContent}
      accessibilityLabel={props.accessibilityLabel ?? ctx.title() ?? undefined}
      accessibilityDescription={props.accessibilityDescription ?? ctx.description() ?? undefined}
      open={ctx.open()}
      onOpenChange={({ open, reason }) => ctx.setOpen(open, { reason, source: inputSource() })}
      onOpen={ctx.onOpen}
      onClose={ctx.onClose}
      onCancel={ctx.onCancel}
      backdropClass={joinClass(lookClasses(backdrop()).class, props.backdropClass)}
      backdropStyle={props.backdropStyle}
      popupClass={joinClass(panel().class, props.class)}
      popupStyle={[panel().rest, props.style ?? null]}
      footer={footer()}
    >
      <MaterialBacking look={material()} box={materialBox(side())}>
        {/* Read in its own insert: the header arrives while the children are made, and must not
            build them again. */}
        <PopupChildren open={ctx.open()}>{ctx.header()}</PopupChildren>
        {/* One position draws the body, scrolling or not, so the children are made inside it and
            the panel's ink reaches their text. */}
        <Body
          style={{ flexGrow: 1, flexShrink: 1, margin: -BODY_BLEED }}
          contentStyle={{ gap: 14, padding: BODY_BLEED }}
          keyboardDismissMode="on-drag"
          keyboardShouldPersistTaps="handled"
        >
          {/* children-lint: a host tag held in a variable reads its children twice; an insert is read once. */}
          {() => <PopupChildren open={ctx.open()}>{props.children}</PopupChildren>}
        </Body>
      </MaterialBacking>
    </BaseSheet>
  );
}

/**
 * The heading block above the body: the title and its description, 2 points apart, and an `action`
 * at its trailing edge (an edit button, a switch). It registers with
 * `SheetContent`, which draws it above the scrolling body, so the heading stays where it is.
 */
export function SheetHeader(props: SheetHeaderProps) {
  const ctx = useSheet();
  const [, rest] = split(props, ["children", "action", "class", "classList", "style"]);
  cleanup(() => ctx.setHeader(null));
  ctx.setHeader(
    <View
      {...rest}
      class={props.class}
      classList={props.classList}
      style={[{ flexDirection: "row", alignItems: "flex-start", gap: 8 }, props.style ?? null]}
    >
      <View style={{ flexGrow: 1, flexShrink: 1, gap: 2 }}>{props.children}</View>
      {props.action ?? null}
    </View>,
  );
  return null;
}

/**
 * The actions of a sheet, one under the other, each as wide as the panel, 8 points apart. It
 * registers with `SheetContent`, which hands it to the panel's footer slot: it stays at the bottom
 * of the part of the panel that shows, at every detent, while the body scrolls above it.
 */
export function SheetFooter(props: SheetFooterProps) {
  const ctx = useSheet();
  const [, rest] = split(props, ["children", "class", "classList", "style"]);
  cleanup(() => ctx.setFooter(null));
  ctx.setFooter(
    <View
      {...rest}
      class={props.class}
      classList={props.classList}
      style={[{ flexDirection: "column", alignItems: "stretch", gap: 8 }, props.style ?? null]}
    >
      {props.children}
    </View>,
  );
  return null;
}

/**
 * A sheet's title, in `DialogTitle`'s type, a heading at level 2 unless the app says otherwise. A
 * string title also names the sheet's dialog for screen readers, unless `SheetContent` has an
 * `accessibilityLabel` of its own.
 */
export function SheetTitle(props: SheetTitleProps) {
  const ctx = useSheet();
  const [own, rest] = split(props, [
    "role",
    "accessibilityLevel",
    "children",
    "class",
    "classList",
    "style",
  ]);
  const kids = computed(() => props.children);
  syncSheetText(() => ctx.title(), ctx.setTitle, kids);
  return (
    <AsText
      {...rest}
      role={own.role ?? "header"}
      accessibilityLevel={own.accessibilityLevel ?? 2}
      class={joinClass(dialogTitle().class, props.class)}
      classList={props.classList}
      style={[dialogTitle().rest, props.style ?? null]}
    >
      {kids()}
    </AsText>
  );
}

/** A sheet's description, in `DialogDescription`'s type: the body size in the muted ink. A string
 * description is read after the panel's name. */
export function SheetDescription(props: SheetDescriptionProps) {
  const ctx = useSheet();
  const [, rest] = split(props, ["children", "class", "classList", "style"]);
  const kids = computed(() => props.children);
  syncSheetText(() => ctx.description(), ctx.setDescription, kids);
  return (
    <AsText
      {...rest}
      class={joinClass(joinClass("text-pretty", dialogText().class), props.class)}
      classList={props.classList}
      style={[dialogText().rest, props.style ?? null]}
    >
      {kids()}
    </AsText>
  );
}

// Shared sheet primitives
// `sheetPanel` is the panel's look, for a panel drawn without `SheetContent` (a frame that shows a sheet in place).

/**
 * A sheet's panel (`nsh/base`'s `Sheet`'s `popupStyle`): the modal layer's
 * opaque face (`resolveSurface({ layer: "modal" })`), shadow and edge (only along the inner side facing
 * the screen, never along the screen edge). At the bottom (or the top) it spans
 * the width, its two inner corners on `shape.modal`, 16 points of padding at
 * its sides and its rows 14 apart, kept above the home indicator (the sheet
 * itself stands above the keyboard), never taller than the screen below the
 * status bar, its cap on a bottom sheet also keeping clear of the hidden
 * title bar's area; a bottom one leads with the grabber. At the top it pads
 * below the hidden title bar's area. At the left or the right it is at most
 * 360 points wide (48 short of a narrow window), its inner corners on
 * `shape.modal`, 20 points of padding inside the safe area; when the window
 * controls sit on that side, its frame starts below the hidden title bar's
 * area: its top edge and outer top corner stand below it, its height shrinks
 * by it, and its content pads as on a window with a system title bar. On
 * every edge a panel touches, its content pads by the safe-area inset
 * (including the outer side of a left or right sheet).
 */
export function sheetPanel(side: SheetSide): ViewStyle {
  // Which edge of a panel clears the hidden title bar, and on a side sheet only when the window's
  // controls sit there; off the desktops, with a system title bar, or under full screen, it is 0.
  const barInset = titleBarInset(side);
  const { edgeWidth, face } = sheetPanelFaceLook();
  if (side === "bottom" || side === "top") {
    const bottom = side === "bottom";
    return {
      ...face,
      ...(bottom
        ? {
            borderTopWidth: edgeWidth,
            borderTopLeftRadius: shape.modal,
            borderTopRightRadius: shape.modal,
            ...sheetTopBand(),
          }
        : {
            borderBottomWidth: edgeWidth,
            borderBottomLeftRadius: shape.modal,
            borderBottomRightRadius: shape.modal,
            paddingTop: `calc(env(safe-area-inset-top) + ${16 + barInset}px)`,
            paddingBottom: 20,
          }),
      ...cornerCurve,
      // A bottom sheet stands above the keyboard while a field has it (`Sheet` lifts it by the keyboard past the home
      // indicator): its room is what the keyboard leaves.
      maxHeight:
        windowSize().height -
        (bottom
          ? safeArea().top + Math.max(0, keyboardFrame().height - safeArea().bottom) + barInset
          : safeArea().bottom) -
        24,
      // physical: the screen's safe-area left and right are its physical ends.
      paddingLeft: "calc(env(safe-area-inset-left) + 16px)",
      paddingRight: "calc(env(safe-area-inset-right) + 16px)",
      // Above the home indicator, which is behind the keyboard while it is up.
      ...(bottom ? { paddingBottom: "calc(env(safe-area-inset-bottom) + 16px)" } : {}),
      ...(bottom ? {} : { gap: 14 }),
    };
  }
  return {
    ...face,
    ...(barInset > 0 ? { top: barInset } : {}),
    width: Math.min(360, windowSize().width - 48),
    ...(side === "right"
      ? { paddingLeft: 20, paddingRight: "calc(env(safe-area-inset-right) + 20px)" }
      : { paddingLeft: "calc(env(safe-area-inset-left) + 20px)", paddingRight: 20 }),
    paddingTop: `calc(env(safe-area-inset-top) + 16px)`,
    paddingBottom: "calc(env(safe-area-inset-bottom) + 16px)",
    gap: 16,
    ...cornerCurve,
    // physical: `side` is the window edge the sheet stands on, so its inner edge (the border and the corners) is physical too.
    ...(side === "right"
      ? {
          borderLeftWidth: edgeWidth,
          borderTopLeftRadius: shape.modal,
          borderBottomLeftRadius: shape.modal,
          ...(barInset > 0 ? { borderTopRightRadius: shape.modal } : {}),
        }
      : {
          borderRightWidth: edgeWidth,
          borderTopRightRadius: shape.modal,
          borderBottomRightRadius: shape.modal,
          ...(barInset > 0 ? { borderTopLeftRadius: shape.modal } : {}),
        }),
  };
}

// Private helpers

/** A sheet panel's face and edge: the modal layer's face in a window. */
function sheetPanelFaceLook(): { readonly edgeWidth: number; readonly face: ViewStyle } {
  const modal = resolveSurface({ layer: "modal" }).style;
  const edge = modal.borderColor;
  return {
    edgeWidth: surfaceBorderWidth(typeof edge === "string" ? edge : undefined),
    face: { ...modal },
  };
}

/** The box a panel's material fills. macOS rounds a material only with one radius for all four
 * corners, so the box runs past the window's edge by the radius and the square end stays unseen. */
function materialBox(side: SheetSide): ViewStyle {
  if (side === "left" || side === "right") return {};
  return {
    borderRadius: shape.modal,
    ...cornerCurve,
    ...(side === "bottom" ? { bottom: -shape.modal } : { top: -shape.modal }),
  };
}

/** Keeps a sheet's dialog title or description in step with its string child, now and when it changes. */
function syncSheetText(
  current: () => string | null,
  set: (text: string | null) => void,
  kids: () => string | JSX.Element | undefined,
): void {
  const text = (): string | null => {
    const value = kids();
    return typeof value === "string" ? value : null;
  };
  if (current() !== text()) set(text());
  effect(() => {
    set(text());
  });
}

/** The body of a sheet that does not scroll: its children, as given. */
function Unscrolled(props: { children?: JSX.Element }) {
  return props.children;
}

type SheetContextValue = OpenState<SheetOpenChangeReason> &
  Pick<SheetProps, "onOpen" | "onClose" | "onCancel"> & {
    /** Where `SheetHeader` leaves its block: `SheetContent` draws it above the scrolling body. */
    header: Signal<JSX.Element | null>;
    setHeader: (node: JSX.Element | null) => void;
    /** Where `SheetFooter` leaves its row: `SheetContent` draws it under the scrolling body. */
    footer: Signal<JSX.Element | null>;
    setFooter: (node: JSX.Element | null) => void;
    /** The title a `SheetTitle` registered, for the panel's accessible name. */
    title: () => string | null;
    setTitle: (title: string | null) => void;
    /** The description a `SheetDescription` registered, read after the name. */
    description: () => string | null;
    setDescription: (description: string | null) => void;
  };

const SheetContext = context<SheetContextValue | null>(null);

function useSheet() {
  const ctx = SheetContext();
  if (!ctx) throw new Error("Sheet parts must be used within <Sheet>");
  return ctx;
}

/** Whether an app's classes give the box a fill of its own at rest. */
function hasFillClass(classes?: string | null): boolean {
  return /(^|\s)bg-/.test(classes ?? "");
}
