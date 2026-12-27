// A row of a list: media, a title, a description and actions.

import type { JSX, TextProps, TextStyle, ViewProps, ViewStyle } from "nsh";
import { cleanup, context, effect, signal, split, Text, View } from "nsh";

import {
  colors,
  control,
  controlHeight,
  font,
  metrics,
  resolveSurface,
  rounded,
  shape,
  stroke,
} from "../../lib/ui/theme";
import { fillInkClass } from "../../lib/ui/feedback";
import { joinClass, lookClasses, selectionClass, weightClass } from "../../lib/ui/look";
import { mountEnter } from "../../lib/ui/motion";
import {
  createReorder,
  type ReorderAppearance,
  ReorderContext,
  type ReorderEvent,
  ReorderKeyContext,
  useReorderRow,
} from "../../lib/ui/reorder";
import {
  ItemInsetProvider,
  itemSeparatorEnd,
  itemSeparatorInset,
  registerItemInset,
} from "../../lib/ui/rows";
import { controlSize, density } from "../../lib/ui/sizes";

/**
 * An item's surface: `default` (nothing around it, for a list of rows with a separator),
 * `outline` (the hairline edge of a surface, one row standing alone) or `muted` (the muted fill,
 * where a section's content sits).
 */
export type ItemVariant = "default" | "outline" | "muted";

/** A row's size: `sm`, one line tighter; `md`, room for a title, a description and a control;
 * `lg`, roomier with larger title and description. */
export type ItemSize = "sm" | "md" | "lg";

/** The size a row's parts take from the `Item` around them (`md` when drawn alone). */
const ItemSizeContext = context<() => ItemSize>(() => "md");

interface ItemOrderValue {
  readonly before: () => boolean;
  readonly mark: () => void;
}

const ItemOrderContext = context<ItemOrderValue | null>(null);

const ItemInsetScopeContext = context<{
  readonly addMedia: (width: () => number | undefined) => () => void;
} | null>(null);

/** The static width a surrounding `ItemMedia` claims, or none. */
const ItemMediaWidthContext = context<(() => number | undefined) | null>(null);

/** Private to item parts: whether content has not started yet (a leading part can claim the start). */
export function itemBeforeContent(): boolean {
  return ItemOrderContext()?.before() ?? false;
}

/** Private to item parts: mark that the item's content has started. */
function markItemContent(): void {
  ItemOrderContext()?.mark();
}

/** Private to leading item parts: register a static media/indicator width on the current item. */
export function registerLeadingMediaWidth(
  width: () => number | undefined,
): (() => void) | undefined {
  return ItemInsetScopeContext()?.addMedia(width);
}

/** Private to leading item parts: whether a surrounding media tile already claims a static width. */
export function itemMediaCoversLeading(): boolean {
  return ItemMediaWidthContext()?.() !== undefined;
}

/** Private provider that tells item parts whether content has started. */
function ItemOrderProvider(props: { children?: JSX.Element }) {
  const started = signal(false);
  return (
    <ItemOrderContext.Provider
      value={{
        before: () => !started(),
        mark: () => {
          if (!started()) started.set(true);
        },
      }}
    >
      {props.children}
    </ItemOrderContext.Provider>
  );
}

/**
 * Whether the list around an `Item` (an `ItemGroup`, a `Listbox`) has been drawn: a row made after
 * that is new and enters (`mountEnter`); the rows drawn with the list show at once.
 */
export const ItemEnterContext = context<() => boolean>(() => false);

/** The `ItemEnterContext` value of a list: false while it draws its first rows, true after. */
export function listDrawn(): () => boolean {
  const drawn = signal(false);
  effect(() => drawn.set(true));
  return drawn;
}

/**
 * What sits before an item's content: `default` (anything the app draws — an avatar, a status
 * dot), `icon` (the tile an icon goes in: a square well with an edge) or `image` (a square that
 * clips what it holds: a photograph, a thumbnail).
 */
export type ItemMediaVariant = "default" | "icon" | "image";

/**
 * A list of items: a column with `role="list"`, drawn as `ul` on the web (`web={{ element }}`
 * overrides it), its rows there `li`. A row only counts as one of its items when it is a direct
 * child of the group: a list that wraps its rows in something else keeps `role="list"` and reads
 * as a list on the screens that take it, but the web sees a `ul` of that other thing.
 */
export type ItemGroupProps = ViewProps & {
  /** A row was dragged or moved to a new place: the app writes its list with `move(list, from,
   * to)`. `to` is the index after the row is taken out of the list. */
  onReorder?: (event: ReorderEvent) => void;
};

/** A hairline between items; it starts at the leftmost item text start in the group. */
export type ItemSeparatorProps = ViewProps;

/**
 * One row: what sits before its content, the content, and the controls after it. Layout only:
 * no chosen state, role or press. Any `accessibilityState` or other view prop passes through
 * untouched; a chosen row is a `ListboxItem`, a pressable row wraps its parts in `Pressable`.
 */
export type ItemProps = ViewProps & {
  /** Default `default`: no surface. `outline` edges the row, `muted` puts it on the muted fill.
   * @default "default"
   */
  variant?: ItemVariant;
  /** Default `md`, room for a title and a description; `sm` is one line tighter; `lg` is
   * roomier with the next type roles up.
   * @default "md"
   */
  size?: ItemSize;
  /** The row's words — its title and its description — are selected and copied together (default
   * `true`), in the primary's tint; `false` leaves them to the platform, as a row that is itself
   * pressable needs (its drag is the press).
   * @default true
   */
  selectable?: boolean;
};

/** What sits before an item's content: an avatar, an icon's tile, a clipping frame. */
export type ItemMediaProps = ViewProps & {
  /** Default `default` (the app's own content); `icon` is a square tile, `image` a square that clips.
   * @default "default"
   */
  variant?: ItemMediaVariant;
};

/** An item's title and description, beside its media and its actions. */
export type ItemContentProps = ViewProps;

/**
 * An item's title. It is a row's label, not a section heading: a list of 200 rows would give a
 * reader 200 headings to jump through. Give it `role="header"` when a row is a section of its own.
 */
export type ItemTitleProps = TextProps;

/** A quieter line under an item's title, wrapping to two lines. */
export type ItemDescriptionProps = TextProps;

/** What sits at an item's end: buttons, a badge, a switch. */
export type ItemActionsProps = ViewProps;

/** A line across the whole row above its content (a title one side, a word the other). */
export type ItemHeaderProps = ViewProps;

/** A line across the whole row under its content. */
export type ItemFooterProps = ViewProps;

/** A list of items, a `ul` on the web. */
export function ItemGroup(props: ItemGroupProps) {
  const drawn = listDrawn();
  const [own, rest] = split(props, [
    "web",
    "class",
    "classList",
    "style",
    "children",
    "onReorder",
    "onLayout",
  ]);
  const reorder = createReorder({ onReorder: () => own.onReorder });
  return (
    <ReorderContext.Provider value={reorder}>
      <View
        {...rest}
        role="list"
        web={{ element: "ul", ...own.web }}
        class={props.class}
        classList={props.classList}
        style={[itemLook.group, props.style ?? null]}
        onLayout={(event) => {
          reorder.layout();
          own.onLayout?.(event);
        }}
      >
        <ItemEnterContext.Provider value={drawn}>
          <ItemInsetProvider>{props.children}</ItemInsetProvider>
        </ItemEnterContext.Provider>
      </View>
    </ReorderContext.Provider>
  );
}

/**
 * A hairline between items, from the group's leftmost item text (its start padding plus any
 * leading media and the gap that follows it) to the rows' end padding, as a phone's list draws it. Rows with the same leading inset share that
 * start; mixed rows fall back to the smallest inset. On the web it is a `li` with `role="none"`:
 * a list's children are `li`s, and a separator is none of its items.
 */
export function ItemSeparator(props: ItemSeparatorProps) {
  const [own, rest] = split(props, ["web", "class", "classList", "style"]);
  const look = () => lookClasses(itemLook.separator);
  return (
    <View
      {...rest}
      role="none"
      web={{ element: "li", ...own.web }}
      class={joinClass(look().class, props.class)}
      classList={props.classList}
      style={[
        look().rest,
        { marginStart: itemSeparatorInset(), marginEnd: itemSeparatorEnd() },
        props.style ?? null,
      ]}
    />
  );
}

let itemRowSequence = 0;

/**
 * One row, `variant="default"` and `size="md"` unless told otherwise; a `li` on the web.
 * It is layout only: no chosen state, role or press. A chosen row is a `ListboxItem` in a
 * `Listbox`; a pressable row wraps its parts in `Pressable`.
 */
export function Item(props: ItemProps) {
  const [own, rest] = split(props, [
    "variant",
    "size",
    "selectable",
    "web",
    "class",
    "classList",
    "style",
    "children",
    "focusable",
    "onLayout",
    "onKeyDown",
    "accessibilityActions",
    "onAccessibilityAction",
    "ref",
  ]);
  const size = (): ItemSize => props.size ?? "md";
  const animate = ItemEnterContext();
  const enter = mountEnter({ enabled: animate });
  // The row's surface, edge and corners are classes, so an app's `class` restyles them.
  const look = () => lookClasses(itemLook.item(props.variant ?? "default", size()));
  const reorder = ReorderContext();
  const inheritedKey = ReorderKeyContext();
  const key = inheritedKey ?? `item-${++itemRowSequence}`;
  const row = useReorderRow(reorder, key, () => !!props.disabled);
  const classOf = () =>
    joinClass(joinClass("group", joinClass(selectionClass, look().class)), props.class);
  const styleOf = () => [look().rest, props.style ?? null];
  const appearance: ReorderAppearance = { class: classOf, style: styleOf };
  const variant = (): ItemVariant => props.variant ?? "default";
  const inset = {
    paddingStart: () => itemStartPadding(variant(), size(), props.style),
    paddingEnd: () => itemEndPadding(variant(), size(), props.style),
    gap: () => itemGap(variant(), size(), props.style),
  };
  const insetHandle = registerItemInset(inset);
  if (insetHandle) cleanup(insetHandle.unregister);
  return (
    <View
      {...rest}
      {...(reorder && row && reorder.active() ? reorder.dragProps(row, appearance) : {})}
      ref={(view) => {
        row?.setView(view ?? undefined);
        if (typeof own.ref === "function") own.ref(view);
      }}
      selectable={props.selectable ?? true}
      focusable={props.focusable ?? (reorder && row && reorder.active() ? true : undefined)}
      web={{ element: "li", ...own.web }}
      class={classOf()}
      classList={props.classList}
      style={[
        look().rest,
        reorder && row && reorder.active() ? { position: "relative" } : null,
        props.style ?? null,
        enter(),
      ]}
      onLayout={(event) => {
        row?.setLayout(event.bounds);
        own.onLayout?.(event);
      }}
      onKeyDown={(event) => {
        if (row) reorder?.keyDown(row, event);
        own.onKeyDown?.(event);
      }}
      accessibilityActions={
        reorder && row && reorder.active()
          ? [
              ...(Array.isArray(own.accessibilityActions) ? own.accessibilityActions : []),
              ...reorder.actions(row),
            ]
          : own.accessibilityActions
      }
      onAccessibilityAction={(event) => {
        if (row && reorder?.accessibilityAction(row, event.actionName)) return;
        own.onAccessibilityAction?.(event);
      }}
    >
      <ItemSizeContext.Provider value={size}>
        <ItemInsetScopeContext.Provider value={insetHandle ?? null}>
          <ItemOrderProvider>{props.children}</ItemOrderProvider>
        </ItemInsetScopeContext.Provider>
      </ItemSizeContext.Provider>
      {row && reorder
        ? () => {
            const side = reorder.indicator(row);
            return side ? <View style={reorderIndicatorStyle(side)} /> : null;
          }
        : null}
    </View>
  );
}

/** An item's media: plain, an icon's tile, or a frame that clips an image. */
export function ItemMedia(props: ItemMediaProps) {
  const [, rest] = split(props, ["variant", "class", "classList", "style", "children"]);
  const size = ItemSizeContext();
  // The tile's fill, edge and corners are classes, so an app's `class` restyles them.
  const look = () => lookClasses(itemLook.media(props.variant ?? "default", size()));
  // A plain media's width is its content's (an avatar, a logo): the look claims none, so the
  // laid-out width stands in until the separators can read it.
  const laidOut = signal<number | undefined>(undefined);
  if (itemBeforeContent()) {
    const unregister = registerLeadingMediaWidth(
      () => itemMediaWidth(props.variant ?? "default", size(), props.style) ?? laidOut(),
    );
    if (unregister) cleanup(unregister);
  }
  return (
    <View
      {...rest}
      onLayout={(event) => {
        laidOut.set(event.bounds.size.width);
        props.onLayout?.(event);
      }}
      class={joinClass(look().class, props.class)}
      classList={props.classList}
      style={[look().rest, props.style ?? null]}
    >
      <ItemMediaWidthContext.Provider
        value={() => itemMediaWidth(props.variant ?? "default", size(), props.style)}
      >
        {props.children}
      </ItemMediaWidthContext.Provider>
    </View>
  );
}

/** An item's title and description. */
export function ItemContent(props: ItemContentProps) {
  markItemContent();
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  return (
    <View
      {...rest}
      class={props.class}
      classList={props.classList}
      style={[itemLook.content, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

/** An item's title. */
export function ItemTitle(props: ItemTitleProps) {
  markItemContent();
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  const size = ItemSizeContext();
  const look = () => lookClasses(itemLook.title(size()));
  return (
    <Text
      {...rest}
      class={joinClass(
        joinClass(
          joinClass(look().class, fillInkClass(control("list").selectedInk, "group-selected")),
          weightClass(control("list").selectedWeight, "group-selected"),
        ),
        props.class,
      )}
      classList={props.classList}
      style={[look().rest, props.style ?? null]}
    >
      {props.children}
    </Text>
  );
}

/** A quieter line under an item's title. */
export function ItemDescription(props: ItemDescriptionProps) {
  markItemContent();
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  const size = ItemSizeContext();
  const look = () => lookClasses(itemLook.description(size()));
  return (
    <Text
      {...rest}
      class={joinClass(joinClass("text-pretty", look().class), props.class)}
      classList={props.classList}
      style={[look().rest, props.style ?? null]}
    >
      {props.children}
    </Text>
  );
}

/** What sits at an item's end. */
export function ItemActions(props: ItemActionsProps) {
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  return (
    <View
      {...rest}
      class={props.class}
      classList={props.classList}
      style={[itemLook.actions, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

/** A line across the row above its content. */
export function ItemHeader(props: ItemHeaderProps) {
  markItemContent();
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  return (
    <View
      {...rest}
      class={props.class}
      classList={props.classList}
      style={[itemLook.full, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

/** A line across the row under its content. */
export function ItemFooter(props: ItemFooterProps) {
  markItemContent();
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  return (
    <View
      {...rest}
      class={props.class}
      classList={props.classList}
      style={[itemLook.full, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

// Private item look

/** An item's parts as the styles they wear: spread each one. */
interface ItemLook {
  /** A list of items: a column, its rows `density.gap` apart. */
  readonly group: ViewStyle;
  /** A hairline between items, room above and below it; it starts at the leftmost row text. */
  readonly separator: ViewStyle;
  /** A row: `variant` picks its surface, `size` its padding and gaps. */
  item(variant: ItemVariant, size: ItemSize): ViewStyle;
  /** What sits before the content: the icon's tile or the image's frame, out of the row's
   * selection (art and an icon say nothing a copy needs). */
  media(variant: ItemMediaVariant, size: ItemSize): ViewStyle;
  /** The title and its description: a column that takes the room the row leaves. */
  readonly content: ViewStyle;
  title(size: ItemSize): TextStyle;
  description(size: ItemSize): TextStyle;
  /** The controls at the row's end: a button or a menu, out of the row's selection. */
  readonly actions: ViewStyle;
  /** A line across the row before its content (a title and a trailing word). */
  readonly full: ViewStyle;
}

/**
 * An item family's look, after shadcn/ui's secondary `Item`, written from the
 * theme's roles: a row with the page's density in its padding and its gaps
 * (`density.pad`, 14 or 16), corners of the theme's control tier (`shape.control`),
 * the title in the text colour at the labels' size and medium weight, the
 * description a step quieter and muted, wrapping to two lines. `default`
 * draws no surface, `outline` the hairline edge of a surface, and `muted` the
 * muted fill (`colors.muted`, shadcn's `bg-muted`): a well that reads on a
 * card and on the page, in either appearance. An icon's tile is a control's box
 * plus 12, on the well with a hairline edge; an image's frame is a square that
 * clips.
 */
const itemLook: ItemLook = {
  get group(): ViewStyle {
    return pointerGroup();
  },
  get separator(): ViewStyle {
    return pointerSeparator();
  },
  item: (variant: ItemVariant, size: ItemSize): ViewStyle => pointerItem(variant, size),
  media: (variant: ItemMediaVariant, size: ItemSize): ViewStyle => {
    if (variant === "default") return plainMedia();
    // A control's box plus 12; `lg` takes the next icon role and height step (no larger theme
    // value exists above the default tile). Read here so a theme switch redraws the tile.
    const lift = size === "lg" ? controlHeight.lg - controlHeight.md : 0;
    const iconTile = (size === "lg" ? metrics.icon.lg : controlSize.control) + 12;
    // A row's own least height less 8.
    const imageTile = controlSize.row - 8 + lift;
    return variant === "icon" ? iconMedia(iconTile) : imageMedia(imageTile);
  },
  get content(): ViewStyle {
    return {
      flexGrow: 1,
      flexShrink: 1,
      // A row that wraps (`flexWrap`, for its header and its footer) breaks the line by the
      // items' base sizes before it shrinks any of them: a base of 0 is what lets the content
      // take the room left of the controls and wrap its text inside it.
      flexBasis: 0,
      minWidth: 0,
      flexDirection: "column",
      gap: 2,
    };
  },
  title: (size: ItemSize): TextStyle => ({
    minWidth: 0,
    flexShrink: 1,
    // `lg` steps from the label role to the title role.
    fontSize: size === "lg" ? font.size("title") : controlSize.label,
    fontWeight: font.weight("label"),
    color: colors.foreground,
  }),
  description: (size: ItemSize): TextStyle => ({
    minWidth: 0,
    flexShrink: 1,
    // `lg` steps from detail to body.
    fontSize: size === "lg" ? font.size("body") : controlSize.detail,
    color: colors.mutedForeground,
    // Two lines, as shadcn's `line-clamp-2`: a third is cut with an ellipsis.
    numberOfLines: 2,
  }),
  get actions(): ViewStyle {
    // A row of controls: they take presses, not part of a copy of the row.
    return {
      flexShrink: 0,
      flexDirection: "row",
      alignItems: "center",
      gap: 8,
      userSelect: "none",
    };
  },
  get full(): ViewStyle {
    return {
      flexBasis: "100%",
      flexDirection: "row",
      alignItems: "center",
      justifyContent: "space-between",
      gap: 8,
    };
  },
};

// Private helpers & looks

/** Flatten a style prop into its last-wins properties (arrays and falsy entries included). */
function flattenStyle(style: unknown): ViewStyle {
  const out: Record<string, unknown> = {};
  const visit = (value: unknown) => {
    if (!value) return;
    if (Array.isArray(value)) {
      for (const item of value) visit(item);
      return;
    }
    if (typeof value === "object") Object.assign(out, value);
  };
  visit(style);
  return out as ViewStyle;
}

/** The number of a style property when it is one (percentages do not resolve statically). */
function numeric(value: unknown): number | undefined {
  return typeof value === "number" ? value : undefined;
}

/** An item row's own start padding, after the app's style overrides. */
function itemStartPadding(variant: ItemVariant, size: ItemSize, style: unknown): number {
  const base = itemLook.item(variant, size);
  const flat = flattenStyle(style);
  return (
    numeric(flat.paddingStart) ??
    numeric(flat.paddingLeft) ??
    numeric(flat.paddingHorizontal) ??
    numeric(flat.padding) ??
    numeric(base.paddingStart) ??
    numeric(base.paddingLeft) ??
    numeric(base.paddingHorizontal) ??
    0
  );
}

/** An item row's end padding, after the app's style overrides. */
function itemEndPadding(variant: ItemVariant, size: ItemSize, style: unknown): number {
  const base = itemLook.item(variant, size);
  const flat = flattenStyle(style);
  return (
    numeric(flat.paddingEnd) ??
    numeric(flat.paddingRight) ??
    numeric(flat.paddingHorizontal) ??
    numeric(flat.padding) ??
    numeric(base.paddingEnd) ??
    numeric(base.paddingRight) ??
    numeric(base.paddingHorizontal) ??
    0
  );
}

/** An item row's gap between its parts, after the app's style overrides. */
function itemGap(variant: ItemVariant, size: ItemSize, style: unknown): number {
  const base = itemLook.item(variant, size);
  const flat = flattenStyle(style);
  return (
    numeric(flat.gap) ?? numeric(flat.columnGap) ?? numeric(flat.rowGap) ?? numeric(base.gap) ?? 0
  );
}

/** A leading item media's static width (only `icon` and `image` tiles have one). */
function itemMediaWidth(
  variant: ItemMediaVariant,
  size: ItemSize,
  style: unknown,
): number | undefined {
  return numeric(flattenStyle(style).width) ?? numeric(itemLook.media(variant, size).width);
}

/** The insertion line while a pointer drags a row over another: a theme accent bar on the side the
 * drop will take. */
function reorderIndicatorStyle(side: "before" | "after"): ViewStyle {
  return {
    position: "absolute",
    left: 0,
    right: 0,
    height: 2,
    backgroundColor: colors.primary,
    ...rounded(shape.control),
    ...(side === "before" ? { top: -1 } : { bottom: -1 }),
    zIndex: 1,
    pointerEvents: "none",
  };
}

/** A row's padding and gaps: `sm` takes four points off, `lg` adds four; no larger density step
 * exists, so `lg` continues the sm/md difference symmetrically. */
const rowBox = (size: ItemSize) =>
  size === "sm"
    ? { paddingVertical: density.pad - 4, paddingHorizontal: density.pad, gap: 10 }
    : size === "lg"
      ? { paddingVertical: density.pad + 4, paddingHorizontal: density.pad, gap: density.gap + 6 }
      : { paddingVertical: density.pad, paddingHorizontal: density.pad, gap: density.gap + 2 };

/** A list of items with a pointer or a touch screen: a column, `density.gap` apart. */
function pointerGroup(): ViewStyle {
  return {
    flexDirection: "column",
    gap: density.gap,
    width: "100%",
  };
}

/** A hairline between items, 4 points above and below. */
function pointerSeparator(): ViewStyle {
  return {
    height: stroke.hairline,
    backgroundColor: colors.line,
    marginVertical: 4,
  };
}

/** A row with a pointer or a touch screen: its surface, its padding, wrapping for a header and a footer. */
function pointerItem(variant: ItemVariant, size: ItemSize): ViewStyle {
  return {
    ...rowBox(size),
    flexDirection: "row",
    flexWrap: "wrap",
    alignItems: "center",
    // A wrapping row packs its lines at the top: a row taller than its one line (a touch row's
    // least height) keeps it in the middle.
    alignContent: "center",
    minHeight: controlSize.row,
    ...rounded(shape.control),
    borderWidth: stroke.hairline,
    borderColor: variant === "outline" ? colors.border : "transparent",
    backgroundColor: variant === "muted" ? colors.muted : "transparent",
  };
}

/** Media with no tile: the app's own avatar or dot, never shrunk. */
function plainMedia(): ViewStyle {
  return { flexShrink: 0, alignItems: "center", justifyContent: "center", userSelect: "none" };
}

/** An icon's tile: a square well with a hairline edge. */
function iconMedia(side: number): ViewStyle {
  return {
    flexShrink: 0,
    width: side,
    height: side,
    alignItems: "center",
    justifyContent: "center",
    ...rounded(shape.control),
    borderWidth: stroke.hairline,
    borderColor: colors.border,
    backgroundColor: resolveSurface({ role: "inset" }).style.backgroundColor,
    userSelect: "none",
  };
}

/** An image's frame: a square that clips. */
function imageMedia(side: number): ViewStyle {
  return {
    flexShrink: 0,
    width: side,
    height: side,
    alignItems: "center",
    justifyContent: "center",
    overflow: "hidden",
    ...rounded(shape.control),
    backgroundColor: resolveSurface({ role: "inset" }).style.backgroundColor,
    userSelect: "none",
  };
}
