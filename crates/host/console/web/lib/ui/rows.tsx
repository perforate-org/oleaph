// The look of a list's rows and the lines between them.

import type { JSX, TextStyle, ViewStyle } from "nsh";
import { cleanup, computed, context, inputModality, signal, Text, View } from "nsh";

import {
  colors,
  control,
  feedback,
  font,
  rounded,
  shape,
  stroke,
  terminal,
  TERMINAL_COLUMN,
  TERMINAL_GAP,
} from "./theme";
import { disabledClass, enabledStateClass } from "./feedback";
import { inkClass, lookClasses } from "./look";
import { controlSize } from "./sizes";
import { type Live, pointer, read } from "./utils";

/** How far a row's hover fill reaches past its content on each side, and its
 * corners: none in the terminal, where a negative margin rounds away but
 * the padding stays a column, pushing the label in. */
const ROW_BLEED = terminal ? 0 : 8;

/** One row in a `RowGroup`: its look is its identity, and its `lit` is read reactively. */
interface RowRecord {
  readonly look: ListRowLook;
  readonly lit: () => boolean;
  /** Whether something is drawn under this row (an expanded panel, a collapsible's content). */
  readonly open: () => boolean;
}

/** A group of rows whose top dividers hide while either neighbour is lit. */
interface RowGroupValue {
  /** The rows in mount order. */
  readonly rows: () => readonly RowRecord[];
  readonly register: (record: RowRecord) => void;
  readonly unregister: (record: RowRecord) => void;
  readonly find: (look: ListRowLook) => RowRecord | undefined;
}

const RowGroupContext = context<RowGroupValue | null>(null);

/** A group of list rows that share separator visibility. */
export function RowGroup(props: { children?: JSX.Element }) {
  const rows = signal<RowRecord[]>([]);
  const value: RowGroupValue = {
    rows,
    register(record) {
      rows.update((list) => [...list, record]);
    },
    unregister(record) {
      rows.update((list) => list.filter((item) => item !== record));
    },
    find(look) {
      return rows().find((item) => item.look === look);
    },
  };
  // One block: its rows abut, their dividers between them, whatever gap the parent lays out.
  return (
    <RowGroupContext.Provider value={value}>
      <View>{props.children}</View>
    </RowGroupContext.Provider>
  );
}

/** The row group around the current component, or `null` outside one. */
function useRowGroup(): RowGroupValue | null {
  return RowGroupContext();
}

/** Options of `listRow`. */
export interface ListRowOptions {
  /** The first row of its list: no `RowDivider` above it, so no room for one. */
  first?: boolean;
  /** More room before the content (a child row under a "Select all"). */
  start?: number;
  /** The app's own leading block before the row's text: its width plus the row's gap. The row's
   * content still lays it out; `RowDivider` uses it to start at the text. */
  leadingWidth?: Live<number | undefined>;
  /** No hover; dimmed to 50% (`disabledClass`). Pass the same value to the control's `disabled`. */
  disabled?: Live<boolean | undefined>;
  /** More style (`flexDirection: "row-reverse"` for a switch at the trailing edge, `alignItems`), over the row's. */
  style?: Live<ViewStyle | undefined>;
  /** An app-owned lit state (selected, active), read reactively. */
  lit?: Live<boolean | undefined>;
  /** Whether something is drawn under this row (an expanded panel), read reactively: its lit state
   * then hides its own divider only, not the divider of the row after the content. */
  open?: Live<boolean | undefined>;
}

/** The props `listRow` gives a pressable row: its fill, corner, ink and opacity in every state as
 * `class` (hover, pressed, disabled), so an app's `class` overrides them; the rest as style. */
interface ListRowLook {
  readonly class: string;
  readonly style: ViewStyle;
  readonly hoverStyle: ViewStyle | undefined;
  readonly activeStyle: ViewStyle | undefined;
  readonly focusVisibleStyle: ViewStyle;
  /** Report the row under the pointer to its `RowGroup`. */
  readonly onMouseEnter: () => void;
  /** Report the row leaving the pointer to its `RowGroup`. */
  readonly onMouseLeave: () => void;
  /** Report the row pressed to its `RowGroup`. */
  readonly onPressDown: () => void;
  /** Report the row released to its `RowGroup`. */
  readonly onPressUp: () => void;
  /** Report the row keyboard-focused to its `RowGroup` (a pointer's focus does not light it). */
  readonly onFocus: () => void;
  /** Report the row blurred to its `RowGroup`. */
  readonly onBlur: () => void;
}

/**
 * Each row look's options, kept off the look itself: a look is spread onto the row's element, so
 * a field on it would reach the host as an unknown prop. `RowDivider` reads `start` and
 * `leadingWidth` here.
 */
const rowOptions = new WeakMap<ListRowLook, ListRowOptions>();

/**
 * A row that is a control (a `Switch`, `Checkbox`, `RadioGroupItem` or an accordion's
 * trigger, its label included): spread it (`<Checkbox {...listRow()}>`).
 * At least `controlSize.row` high (the theme's tallest height: 32 with a pointer, 48 on a touch
 * screen in NSH Gallery),
 * its items on one line. Under the pointer the theme's list hover wash fills it,
 * reaching `ROW_BLEED` (8) past the content on both sides with rounded
 * corners, so the content stays where the section's padding puts it: put
 * rows on a padded surface (`cardSurface({ padded: true })`). Pressed it
 * dims to 70%, natively; keyboard focus is `feedback.focusRing()`; disabled, 50% and
 * no hover. The hairline above a row that is not the first is a
 * `RowDivider` among its children; the point it takes stays in the padding,
 * so nothing moves.
 *
 * Its corner and its hover, pressed and disabled states are `class` (a `hover:`
 * `bg-…`); the foreground ink stays the row's own, so its content takes it by inheritance and the
 * app's `class` overrides both (`<Checkbox {...listRow()} class="bg-destructive">`);
 * the row's layout, and the focus ring (an outline, which a class cannot say yet), are style.
 */
export function listRow(o?: ListRowOptions): ListRowLook {
  const group = useRowGroup();
  const hovered = signal(false);
  const pressed = signal(false);
  const focused = signal(false);
  const lit = computed(() => {
    if (read(o?.disabled)) return false;
    // Only focus the keyboard moved (what draws `focusVisibleStyle`) lights a row: a pointer press
    // focuses it too, and `inputModality` is what `focus-visible:` follows.
    const focusVisible = focused() && inputModality() !== "pointer";
    return Boolean(read(o?.lit)) || hovered() || pressed() || focusVisible;
  });
  let record: RowRecord | undefined;
  const first = () => (group && record ? group.rows().indexOf(record) === 0 : Boolean(o?.first));
  const look: ListRowLook = {
    get class(): string {
      return [
        "text-foreground",
        lookClasses(listRowStyle(o, first())).class,
        enabledStateClass(!!read(o?.disabled), listRowHover(), "hover"),
        enabledStateClass(!!read(o?.disabled), listRowActive(), "active"),
        disabledClass(),
      ]
        .filter(Boolean)
        .join(" ");
    },
    get style(): ViewStyle {
      return lookClasses(listRowStyle(o, first())).rest ?? {};
    },
    get hoverStyle(): ViewStyle | undefined {
      return read(o?.disabled) ? undefined : lookClasses(listRowHover()).rest;
    },
    get activeStyle(): ViewStyle | undefined {
      return read(o?.disabled) ? undefined : lookClasses(listRowActive()).rest;
    },
    get focusVisibleStyle(): ViewStyle {
      return feedback.focusRing();
    },
    onMouseEnter() {
      if (!read(o?.disabled)) hovered.set(true);
    },
    onMouseLeave() {
      hovered.set(false);
      pressed.set(false);
    },
    onPressDown() {
      if (!read(o?.disabled)) pressed.set(true);
    },
    onPressUp() {
      pressed.set(false);
    },
    onFocus() {
      if (!read(o?.disabled)) focused.set(true);
    },
    onBlur() {
      focused.set(false);
    },
  };
  if (o) rowOptions.set(look, o);
  if (group) {
    record = { look, lit, open: () => Boolean(read(o?.open)) };
    group.register(record);
    cleanup(() => {
      if (record) group.unregister(record);
    });
  }
  return look;
}

/** A row at rest, before its classes are split off. */
function listRowStyle(o: ListRowOptions | undefined, first: boolean): ViewStyle {
  return {
    minHeight: controlSize.row,
    flexDirection: "row",
    alignItems: "center",
    gap: controlSize.gap,
    paddingVertical: controlSize.padding,
    paddingTop: controlSize.padding + (first || terminal ? 0 : 1),
    marginHorizontal: -ROW_BLEED,
    paddingStart: ROW_BLEED + (o?.start ?? 0),
    paddingEnd: ROW_BLEED,
    ...rounded(shape.control),
    ...read(o?.style),
  };
}

/** The fill under the pointer: the list hover wash, a foreground state layer. */
function listRowHover(): ViewStyle {
  return { backgroundColor: control("list").hover };
}

/** The face while pressed. */
function listRowActive(): ViewStyle {
  return { opacity: feedback.passive.pressedOpacity };
}

/**
 * Whether the hairline above a `listRow` shows: never above the first row; hidden while the row
 * or its neighbour is lit (none in the terminal, whose rows are one row each).
 */
export function dividerShown(
  index: number,
  lit: readonly boolean[],
  open: readonly boolean[] = [],
): boolean {
  if (index <= 0) return false;
  // A lit row above hides the line between them only when it is its neighbour: an open row has its
  // panel between them, so its lit state does not reach the next row's divider.
  return !lit[index] && (open[index - 1] || !lit[index - 1]);
}

/**
 * What a control's row draws ahead of its label (`Checkbox`'s box, `RadioGroupItem`'s ring): its
 * width plus the row's gap. Row-level components provide it; `RowDivider` reads it so the line
 * starts at the text.
 */
export const RowLeadingContext = context<() => number>(() => 0);

/**
 * A private registry shared by an item list and its separators: rows register how far their
 * content starts, and leading media register their static width. `ListboxSeparator` and
 * `ItemSeparator` read it.
 */
interface ItemInsetRow {
  readonly paddingStart: () => number;
  readonly paddingEnd: () => number;
  readonly gap: () => number;
}

interface ItemInsetHandle {
  /** A leading media/indicator reports its look's static width; returns its cleanup. */
  readonly addMedia: (width: () => number | undefined) => () => void;
  readonly unregister: () => void;
}

interface ItemInsetValue {
  readonly insets: () => readonly (() => number)[];
  readonly ends: () => readonly (() => number)[];
  readonly register: (row: ItemInsetRow) => ItemInsetHandle;
}

const ItemInsetContext = context<ItemInsetValue | null>(null);

/**
 * Private provider for an item list's inset registry. It reads each item's look's static start
 * padding, gap and leading media width (no measuring): an item only registers its width when it
 * draws before the content. The registry never depends on item order, so items may be inserted,
 * filtered or reordered freely.
 */
export function ItemInsetProvider(props: { children?: JSX.Element }) {
  const insets = signal<(() => number)[]>([]);
  const ends = signal<(() => number)[]>([]);
  const value: ItemInsetValue = {
    insets,
    ends,
    register(row) {
      const media = signal<(() => number | undefined)[]>([]);
      const inset = () => {
        let offset = 0;
        for (const readWidth of media()) {
          const width = readWidth();
          if (width !== undefined && width > 0) offset += width + row.gap();
        }
        return row.paddingStart() + offset;
      };
      insets.update((list) => [...list, inset]);
      ends.update((list) => [...list, row.paddingEnd]);
      return {
        addMedia(width) {
          media.update((list) => [...list, width]);
          return () => media.update((list) => list.filter((item) => item !== width));
        },
        unregister: () => {
          insets.update((list) => list.filter((item) => item !== inset));
          ends.update((list) => list.filter((item) => item !== row.paddingEnd));
        },
      };
    },
  };
  return <ItemInsetContext.Provider value={value}>{props.children}</ItemInsetContext.Provider>;
}

/**
 * Private to the item parts: register an item's start padding and gap; returns its media
 * registration and cleanup, if inside a provider.
 */
export function registerItemInset(row: ItemInsetRow): ItemInsetHandle | undefined {
  return ItemInsetContext()?.register(row);
}

/**
 * Private to the separators: the leftmost item text start among the group's items (the minimum
 * registered static inset), read reactively as items and media mount or leave.
 */
export function itemSeparatorInset(): number {
  const registry = ItemInsetContext();
  if (!registry) return 0;
  let min: number | undefined;
  for (const readInset of registry.insets()) {
    const inset = readInset();
    if (min === undefined || inset < min) min = inset;
  }
  return min ?? 0;
}

/**
 * Private to the separators: where the group's items end their content (the least registered end
 * padding), so a separator stops where the rows' trailing parts stop.
 */
export function itemSeparatorEnd(): number {
  const registry = ItemInsetContext();
  if (!registry) return 0;
  let min: number | undefined;
  for (const row of registry.ends()) {
    const end = row();
    if (min === undefined || end < min) min = end;
  }
  return min ?? 0;
}

/**
 * The hairline above a `listRow`: hidden while the row or the row above it is lit. Its left end
 * starts where the row's text starts (past its bleed, `start`, the app's `leadingWidth` block and any
 * marker the control draws); the right end keeps the row's bleed.
 */
export function RowDivider(props: { show?: boolean; row?: ListRowLook; testID?: string }) {
  const group = useRowGroup();
  const record = props.row && group ? group.find(props.row) : undefined;
  const builtInLeading = RowLeadingContext();
  const options = () => (props.row ? rowOptions.get(props.row) : undefined);
  const shown = () => {
    if (record && group) {
      const rows = group.rows();
      const index = rows.indexOf(record);
      return (
        index >= 0 &&
        dividerShown(
          index,
          rows.map((item) => item.lit()),
          rows.map((item) => item.open()),
        )
      );
    }
    return Boolean(props.show);
  };
  return (
    // The terminal draws no divider: its rows are lines of text, so the element is left out.
    <If when={shown() && !terminal}>
      <View
        testID={props.testID}
        class={lookClasses({ backgroundColor: colors.line }).class}
        style={{
          pointerEvents: "none",
          position: "absolute",
          top: 0,
          // The line starts where the row's text starts: past the row's bleed, its own `start`,
          // the app's leading block and any marker the row's control draws.
          start:
            ROW_BLEED +
            (options()?.start ?? 0) +
            (read(options()?.leadingWidth) ?? 0) +
            builtInLeading(),
          end: ROW_BLEED,
          height: stroke.hairline,
        }}
      />
    </If>
  );
}

/** The terminal's labels' column, so the details after them line up. */
const LABEL_WIDTH = 16 * TERMINAL_COLUMN;

/**
 * The least a label keeps, with a pointer, beside a wide control (a
 * combobox, a select), which gives way first in a narrow window. A touch
 * screen's controls take their content's width, so the label takes the rest.
 */
const LABEL_MIN = 96;

/** The least a terminal's detail keeps beside its label: narrower, it wraps under it. */
const DETAIL_WIDTH = 24 * TERMINAL_COLUMN;

/** The label's column, its label and its detail: the terminal lays them out on one line. */
function rowLabelLook(): { column: ViewStyle; label: TextStyle; detail: TextStyle } {
  const label: TextStyle = {
    flexShrink: 0,
    fontSize: controlSize.label,
    fontWeight: font.weight("body"),
  };
  const detail: TextStyle = { flexShrink: 1, fontSize: controlSize.detail };
  // A terminal's gap is in the label's column: a row's gaps give first when its detail wraps,
  // which would move the details off their column. The gap is the label's own end padding, so a
  // label longer than its column still keeps it before the detail. With less than DETAIL_WIDTH
  // beside the label, the detail goes under it, as elsewhere.
  if (terminal)
    return {
      column: { flex: 1, flexDirection: "row", flexWrap: "wrap" },
      label: { ...label, minWidth: LABEL_WIDTH + TERMINAL_GAP, paddingEnd: TERMINAL_GAP },
      detail: { ...detail, flexGrow: 1, flexBasis: DETAIL_WIDTH },
    };
  return { column: { flex: 1, minWidth: pointer ? LABEL_MIN : undefined, gap: 2 }, label, detail };
}

/**
 * A row's label and a quieter line under it (after it in the terminal):
 * `controlSize.label`, regular weight, the detail 12 points with a
 * pointer, 13 on a touch screen, muted, wrapping rather than cut short
 * beside a control. Its ink is the row's, inherited: a row states it (`listRow`'s
 * `text-foreground`, and the accent pair under the pointer), so the label follows the fill it lies on.
 */
export function RowLabel(props: { label: string; description?: string }) {
  const look = rowLabelLook();
  return (
    <View style={look.column}>
      <Text style={look.label}>{props.label}</Text>
      <If when={props.description}>
        {/* It wraps rather than lose its end to `…`. */}
        <Text class={inkClass(colors.mutedForeground)} style={look.detail}>
          {props.description}
        </Text>
      </If>
    </View>
  );
}
