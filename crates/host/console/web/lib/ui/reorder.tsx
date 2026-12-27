// Reordering rows by dragging or with the keys, for `Listbox` and `ItemGroup`.

import type { JSX, KeyEvent, StyleProp, ViewProps, ViewRef, ViewStyle } from "nsh";
import { cleanup, context, signal, View } from "nsh";
import { t } from "nsh/i18n";

import { colors, rounded, shape, stroke } from "./theme";
import { createMeasure } from "./measure";
import { controlSize } from "./sizes";

/** Which way a reorderable list runs; the visual order reads y in a column and x in a row. */
export type ReorderOrientation = "vertical" | "horizontal";

/** A row moved by the user's drag or keys: the index it left and the index it lands on after it is
 * taken out of the list. */
export type ReorderEvent = {
  /** The row's index before the move. */
  from: number;
  /** The row's index after it is taken out and inserted again. */
  to: number;
};

/** What a reorder controller needs from its list. */
export type ReorderOptions = {
  /** Whether reordering is on: the list has an `onReorder` and is not disabled. */
  active?: () => boolean;
  /** The app's `onReorder`, read live so a callback swapped in later is the one called. */
  onReorder?: () => ((event: ReorderEvent) => void) | undefined;
  /** The list's direction; vertical rows are read by page y. */
  orientation?: () => ReorderOrientation;
  /** The whole list is disabled: no row drags and no key or action moves it. */
  disabled?: () => boolean;
};

/** The classes and styles a row wears, reused for the drag preview it lifts. */
export type ReorderAppearance = {
  /** The row's class names. */
  class: () => string | undefined;
  /** The row's style, without the reorder layer's own positioning. */
  style: () => StyleProp<ViewStyle>;
};

/** A row registered with a reorder controller. */
export interface ReorderRow {
  /** The row's stable key: the `ListboxItem` value, or the `Item`'s own identity. */
  readonly key: string;
  /** Whether the row may be dragged or moved; read live. */
  readonly disabled: () => boolean;
  /** The row's measured width, before layout `undefined`. */
  readonly width: () => number | undefined;
  /** The row's measured height, before layout `undefined`. */
  readonly height: () => number | undefined;
  /** The view the row draws, measured for its page position. */
  readonly view: () => ViewRef | undefined;
  /** Records the row's view when it mounts. */
  readonly setView: (view: ViewRef | undefined) => void;
  /** Records the row's layout box. */
  readonly setLayout: (bounds: { size: { width: number; height: number } }) => void;
  /** Measures the row now and returns its page position, or `null` when it has no box. */
  readonly place: () => Promise<{ x: number; y: number } | null>;
}

/** What a list's parts use to register rows and react to the pointer and keys. */
export interface ReorderController {
  /** Whether the list has an `onReorder` and is not disabled. */
  readonly active: () => boolean;
  /** Schedules a fresh measure of the rows' page positions. */
  readonly layout: () => void;
  /** The row's side of the insertion line while a drag is over it, else `null`. */
  readonly indicator: (row: ReorderRow) => "before" | "after" | null;
  /** The keys' current visual order, or `undefined` while reordering is off. */
  readonly orderKeys: () => readonly string[] | undefined;
  /** Registers one row; the same key already registered is left alone. */
  register: (row: ReorderRow) => void;
  /** Removes a row and any drag mark on it. */
  unregister: (row: ReorderRow) => void;
  /** The drag props a row takes while reordering is on, or none while it is off. */
  dragProps: (row: ReorderRow, appearance: ReorderAppearance) => Partial<ReorderDragProps>;
  /** The row's keydown: Alt+Up/Down moves it one place and keeps the focus on it. */
  keyDown: (row: ReorderRow, event: KeyEvent) => boolean;
  /** The accessibility actions the row adds while reordering is on. */
  actions: (row: ReorderRow) => { name: string; label: string }[];
  /** Runs one of the row's reorder accessibility actions; false for any other name. */
  accessibilityAction: (row: ReorderRow, actionName: string) => boolean;
  /** Moves the row `key` by `step` places; the move stops at either end. */
  moveKey: (key: string, step: number) => boolean;
}

type ReorderDragProps = Pick<
  ViewProps,
  "dragValue" | "dragPreview" | "canDrop" | "onDragEnter" | "onDragOver" | "onDragLeave" | "onDrop"
>;

/** The row's action names: namespaced so an app's own actions keep their names. */
const MOVE_UP = "reorder-move-up";
const MOVE_DOWN = "reorder-move-down";

/** The context a reorderable list provides its rows; `null` outside one. */
export const ReorderContext = context<ReorderController | null>(null);

/** The key a row takes inside a reorderable list; `null` when the row generates its own. */
export const ReorderKeyContext = context<string | null>(null);

/** A drag mark on one row: which row, which side, and the value being dragged. */
type Indicator = {
  row: string;
  side: "before" | "after";
  value: string;
};

/** The visual order as a signal, and the row identity as the key override. */
type MeasureRow = ReorderRow & {
  readonly place: () => Promise<{ x: number; y: number } | null>;
};

/**
 * Creates a reorder controller for a list. The rows register themselves and report their layout;
 * the controller measures their page positions to learn their visual order (which a spanned
 * column or wrapped row does not give from registration alone), then computes drag and key moves
 * against that order. Nothing is stored in the app's data: every move calls `onReorder` with the
 * indices and waits for the app to write its list.
 */
export function createReorder(options: ReorderOptions = {}): ReorderController {
  const rows = signal<ReorderRow[]>([]);
  const visualOrder = signal<readonly string[] | null>(null);
  const mark = signal<Indicator | null>(null);
  const active = () =>
    (options.active ? options.active() : !!options.onReorder?.()) &&
    !(options.disabled?.() ?? false);
  let disposed = false;
  let scheduled = false;
  let running = false;
  let rerun = false;

  cleanup(() => {
    disposed = true;
  });

  const ordered = (): ReorderRow[] => {
    const list = rows();
    const order = visualOrder();
    if (!order || order.length === 0) return list;
    const rank = new Map<string, number>();
    order.forEach((key, index) => rank.set(key, index));
    return list.toSorted((a, b) => {
      const ai = rank.get(a.key);
      const bi = rank.get(b.key);
      if (ai === undefined) return bi === undefined ? 0 : 1;
      if (bi === undefined) return -1;
      return ai - bi;
    });
  };

  const setOrder = (keys: readonly string[]) => {
    visualOrder.set(keys);
  };

  const refresh = async () => {
    if (running) {
      rerun = true;
      return;
    }
    running = true;
    try {
      do {
        rerun = false;
        if (!active() || disposed) break;
        const list = rows();
        if (list.length === 0) {
          setOrder([]);
          continue;
        }
        const horizontal = (options.orientation?.() ?? "vertical") === "horizontal";
        const placed = await Promise.all(
          list.map(async (row, index) => ({ row, index, at: await row.place() })),
        );
        if (!active() || disposed) break;
        const current = rows();
        if (
          current.length !== list.length ||
          current.some((row, index) => row.key !== list[index]?.key)
        ) {
          rerun = true;
          continue;
        }
        if (placed.some((entry) => entry.at === null)) continue;
        const keys = placed
          .toSorted((a, b) => {
            const av = horizontal ? a.at!.x : a.at!.y;
            const bv = horizontal ? b.at!.x : b.at!.y;
            if (av !== bv) return av - bv;
            return a.index - b.index;
          })
          .map((entry) => entry.row.key);
        const previous = visualOrder();
        if (previous?.length !== keys.length || previous.some((key, i) => key !== keys[i])) {
          setOrder(keys);
        }
      } while (rerun && active() && !disposed);
    } finally {
      running = false;
      if (rerun && active() && !disposed) layout();
    }
  };

  const layout = () => {
    if (!active() || disposed || scheduled) return;
    scheduled = true;
    requestAnimationFrame(() => {
      scheduled = false;
      void refresh();
    });
  };

  const focusKey = (key: string) => {
    const apply = () => {
      if (disposed) return;
      const row = rows().find((entry) => entry.key === key);
      if (row && !row.disabled()) row.view()?.focus();
    };
    apply();
    requestAnimationFrame(() => {
      apply();
      layout();
    });
  };

  const commitMove = (key: string, target: number): boolean => {
    const callback = options.onReorder?.();
    if (!callback || !active()) return false;
    const list = ordered();
    const from = list.findIndex((row) => row.key === key);
    if (from < 0) return false;
    const row = list[from]!;
    if (row.disabled()) return false;
    const to = Math.max(0, Math.min(target, list.length - 1));
    if (to === from) return false;
    const keys = list.map((entry) => entry.key);
    keys.splice(from, 1);
    keys.splice(to, 0, key);
    setOrder(keys);
    callback({ from, to });
    focusKey(key);
    layout();
    return true;
  };

  const moveKey = (key: string, step: number): boolean => {
    if (!active()) return false;
    const list = ordered();
    const from = list.findIndex((row) => row.key === key);
    if (from < 0) return false;
    return commitMove(key, from + step);
  };

  const resolveDrop = (
    sourceKey: string,
    targetKey: string,
    side: "before" | "after",
  ): { from: number; to: number } | null => {
    const list = ordered();
    const from = list.findIndex((row) => row.key === sourceKey);
    const targetIndex = list.findIndex((row) => row.key === targetKey);
    if (from < 0 || targetIndex < 0) return null;
    if (list[from]!.disabled()) return null;
    const insert = targetIndex + (side === "after" ? 1 : 0);
    const to = insert > from ? insert - 1 : insert;
    if (to === from) return null;
    return { from, to };
  };

  const clearMark = (value?: unknown, rowKey?: string) => {
    const at = mark();
    if (!at) return;
    if (value !== undefined && at.value !== value) return;
    if (rowKey !== undefined && at.row !== rowKey) return;
    mark.set(null);
  };

  const sideAt = (event: { y: number; height: number }): "before" | "after" =>
    event.y < event.height / 2 ? "before" : "after";

  const preview = (row: ReorderRow, appearance: ReorderAppearance): JSX.Element => (
    <View
      style={{
        width: row.width() ?? 0,
        height: row.height() ?? controlSize.row,
        overflow: "hidden",
        backgroundColor: colors.card,
        borderWidth: stroke.hairline,
        borderColor: colors.border,
        ...rounded(shape.control),
      }}
    >
      <View
        class={appearance.class()}
        style={[appearance.style(), { width: "100%", height: "100%" }]}
      />
    </View>
  );

  const controller: ReorderController = {
    active,
    layout,
    indicator: (row) => {
      const at = mark();
      return at?.row === row.key ? at.side : null;
    },
    orderKeys: () => (active() ? ordered().map((row) => row.key) : undefined),
    register: (row) => {
      const list = rows();
      if (list.some((entry) => entry.key === row.key)) return;
      rows.set([...list, row]);
      layout();
    },
    unregister: (row) => {
      const list = rows();
      if (!list.some((entry) => entry.key === row.key)) return;
      rows.set(list.filter((entry) => entry.key !== row.key));
      clearMark(undefined, row.key);
      const order = visualOrder();
      if (order) setOrder(order.filter((key) => key !== row.key));
      layout();
    },
    dragProps: (row, appearance) => {
      if (!active() || row.disabled()) return {};
      return {
        dragValue: row.key,
        dragPreview: preview(row, appearance),
        canDrop: (value) => {
          if (typeof value !== "string" || value === row.key) return false;
          return rows().some((entry) => entry.key === value && !entry.disabled());
        },
        onDragEnter: (event) => {
          if (typeof event.value !== "string") return;
          const at = mark();
          if (at && (at.row !== row.key || at.value !== event.value)) mark.set(null);
        },
        onDragOver: (event) => {
          if (!active() || typeof event.value !== "string") return;
          const source = event.value;
          const side = sideAt(event);
          const move = resolveDrop(source, row.key, side);
          if (!move) {
            clearMark(source, row.key);
            return;
          }
          mark.set({ row: row.key, side, value: source });
        },
        onDragLeave: (event) => {
          clearMark(event.value, row.key);
        },
        onDrop: (event) => {
          if (!active() || typeof event.value !== "string") return;
          const source = event.value;
          mark.set(null);
          const move = resolveDrop(source, row.key, sideAt(event));
          if (move) commitMove(source, move.to);
        },
      };
    },
    keyDown: (row, event) => {
      if (!active() || !event.modifiers.alt) return false;
      const modifiers = event.modifiers;
      if (modifiers.control || modifiers.platform || modifiers.shift || modifiers.altGraph) {
        return false;
      }
      const step = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0;
      if (step === 0) return false;
      return moveKey(row.key, step);
    },
    actions: (row) =>
      active() && !row.disabled()
        ? [
            { name: MOVE_UP, label: t("ui.moveUp") },
            { name: MOVE_DOWN, label: t("ui.moveDown") },
          ]
        : [],
    accessibilityAction: (row, actionName) => {
      if (!active()) return false;
      if (actionName === MOVE_UP) return moveKey(row.key, -1);
      if (actionName === MOVE_DOWN) return moveKey(row.key, 1);
      return false;
    },
    moveKey,
  };
  return controller;
}

/**
 * Registers one item with its list's reorder controller and reports its view and layout. A part
 * that is not inside a reorderable list gets `null` and does no work.
 */
export function useReorderRow(
  controller: ReorderController | null,
  key: string,
  disabled: () => boolean,
): ReorderRow | null {
  if (!controller) return null;
  const box = createMeasure();
  const view = signal<ViewRef | undefined>(undefined);
  const row: MeasureRow = {
    key,
    disabled,
    width: () => box.width(),
    height: () => box.height(),
    view: () => view(),
    setView: (next) => {
      view.set(next);
      controller.layout();
    },
    setLayout: (bounds) => {
      box.set({ width: bounds.size.width, height: bounds.size.height });
      controller.layout();
    },
    place: async () => {
      const measured = await box.measure(view());
      return measured?.pagePosition ?? null;
    },
  };
  controller.register(row);
  cleanup(() => controller.unregister(row));
  return row;
}
