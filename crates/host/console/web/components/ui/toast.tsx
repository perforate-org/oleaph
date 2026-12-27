// A short message about something that just happened.

import type { Component, JSX, Signal, StyleProp, TextStyle, ViewStyle } from "nsh";
import {
  announce,
  cleanup,
  computed,
  context,
  keyboardFrame,
  Overlay,
  signal,
  split,
  Text,
  View,
  windowSize,
} from "nsh";
import {
  Toast as BaseToast,
  type ToastEntry,
  ToastManager,
  type ToastProps as BaseToastProps,
  ToastStack,
} from "nsh/base";
import { t } from "nsh/i18n";

import {
  buttonCorner,
  colors,
  control,
  controlHeight,
  feedback,
  font,
  motion,
  resolveSurface,
  rounded,
  shape,
  surfaceBorderWidth,
} from "../../lib/ui/theme";
import { Button } from "./button";
import { notificationHaptic } from "../../lib/ui/haptics";
import { CircleCheck, CircleX, Icon, type IconNode, Info, TriangleAlert, X } from "../../lib/ui/icons";
import { hasModalRoot, registerLayer } from "../../lib/ui/layer";
import { joinClass, lookClasses } from "../../lib/ui/look";
import { motionClass, pressTransition } from "../../lib/ui/motion";
import { grooveRadius, sidePadding } from "../../lib/ui/sizes";
import { titleBarInset } from "../../lib/ui/surface-look";
import { tabularNumerals } from "../../lib/ui/typography";
import { partTestID, pointer } from "../../lib/ui/utils";
import { Spinner } from "./spinner";

/** What a toast is about. Sonner's names: `success`, `error`, `warning`, `info`, `loading`. */
export type ToastType = "success" | "error" | "warning" | "info" | "loading";

/**
 * Why a toast went: its time ran out (`timeout`), its close button (`close-press`), a pointer
 * swiped it (`swipe`), Escape (`escape`), its own action button (`action`), or `toast.dismiss`
 * (`imperative`).
 */
export type ToastDismissReason =
  "timeout" | "close-press" | "swipe" | "escape" | "action" | "imperative";

/** What a toast's `onDismiss` hears: why it went, and the action's words when that took it away. */
export interface ToastDismissDetails {
  reason: ToastDismissReason;
  /** The action button's `label`, when `reason` is `"action"`. */
  actionLabel?: string;
}

/** The close button a toast offers (`ToastOptions.closeButton`). */
export interface ToastCloseOptions {
  /** The words naming it, in place of the toaster's "Close" (in the app's language). */
  label?: string;
}

/** The action a toast offers (`ToastOptions.action`). */
export interface ToastActionOptions {
  /** The words on its button. */
  label: string;
  onPress?: () => void;
}

/**
 * What `toast` takes: an id to replace, a description, how long it stays, a type, an action,
 * a close button. `progress` is the bar under the text (0 to 1); sonner has no progress, and the
 * upload scene needs one.
 */
export interface ToastOptions {
  id?: string;
  description?: string;
  /** Milliseconds it stays. Omitted is the toaster's duration. `Infinity` stays until dismissed. */
  duration?: number;
  type?: ToastType;
  action?: ToastActionOptions;
  /**
   * The close button: `{ label }` draws it, labelled with that (the toaster's own "Close", in the
   * app's language, when it is left out). Absent, the toast has none.
   */
  closeButton?: ToastCloseOptions;
  /** A bar under the text, 0 to 1. `null` clears it. */
  progress?: number | null;
  /**
   * Called once it is gone, with why. `nsh/base` owns the dismissal, so a toast cannot be kept:
   * there is no way to veto one.
   */
  onDismiss?: (details: ToastDismissDetails) => void;
  /** The toast's test id: its parts take it as a prefix (`<testID>-title`, `<testID>-icon`, …). */
  testID?: string;
}

/** A change `toast.update` applies in place. `null` clears `description`, `action` or `progress`. */
export type ToastUpdate = {
  title?: string;
  description?: string | null;
  type?: ToastType;
  action?: ToastActionOptions | null;
  closeButton?: ToastCloseOptions | null;
  progress?: number | null;
  duration?: number;
};

/** One moment of a toaster, for a log. `expanded` is the stack opening or closing. */
export interface ToastEvent {
  phase: "push" | "presented" | "ending" | "removed" | "expanded";
  id?: string;
  expanded?: boolean;
}

/**
 * A toaster's toasts: `toast("Saved")` shows one and returns its id; the type helpers set `type`,
 * `update` changes one where it is, `dismiss` takes one (or all) away.
 */
export interface ToastApi {
  (title: string, options?: ToastOptions): string;
  success: (title: string, options?: ToastOptions) => string;
  error: (title: string, options?: ToastOptions) => string;
  warning: (title: string, options?: ToastOptions) => string;
  info: (title: string, options?: ToastOptions) => string;
  loading: (title: string, options?: ToastOptions) => string;
  update: (id: string, change: ToastUpdate) => boolean;
  dismiss: (id?: string) => void;
}

/**
 * `nsh/base`'s toast root in the look of `toastLook`, its children laid out in a grid of its own:
 * the icon's column (`ToastIcon`, from `type`), the text's (`ToastTitle`, `ToastDescription`, the
 * `ToastProgress` bar under them), then the `ToastAction` and the `ToastClose`. Every base prop
 * passes through; `style` goes over the look's.
 */
export type ToastProps = BaseToastProps & {
  /** What it is about: gives it the type's icon, in a column of its own. */
  type?: ToastType;
  children?: JSX.Element;
};

/** A toast. Its children are its parts; it draws the surface they sit on. */
export function Toast(props: ToastProps) {
  const [, rest] = split(props, [
    "type",
    "children",
    "class",
    "classList",
    "style",
    "role",
    "accessibilityLiveRegion",
  ]);
  const hasIcon = () => props.type !== undefined;
  const material = computed(() => {
    const look = resolveSurface({ layer: "toast" });
    return { style: look.materialStyle, props: look.platformProps };
  });
  // Each look is split once per read, and its class and rest both come from that one split.
  const frame = computed(() => lookClasses(toastLook(hasIcon(), material().style)));
  const ink = computed(() => lookClasses({ color: resolveSurface({ layer: "toast" }).ink }));
  return (
    <ToastContext.Provider value={{ type: () => props.type, hasIcon, testID: () => props.testID }}>
      <BaseToast
        {...rest}
        {...material().props}
        role={props.role ?? (props.type === "error" ? "alert" : "status")}
        accessibilityLiveRegion={
          props.accessibilityLiveRegion ?? (props.type === "error" ? "assertive" : "polite")
        }
        class={joinClass(joinClass(frame().class, ink().class), props.class)}
        classList={props.classList}
        style={[frame().rest, props.style ?? null]}
      >
        {props.children}
      </BaseToast>
    </ToastContext.Provider>
  );
}

/**
 * A toast's mark, from its `type`: the glyph of `success`, `error`, `warning` or `info` in that
 * colour, a spinner while `loading`. It takes the first column; without a `type` there is none.
 */
export function ToastIcon() {
  const toast = ToastContext();
  const loading = () => toast.type() === "loading";
  const spec = () => {
    const type = toast.type();
    return type === undefined || type === "loading" ? undefined : kinds[type];
  };
  return (
    <If when={toast.type() !== undefined}>
      <If
        when={loading()}
        else={
          <If when={spec()}>
            {(entry) => (
              <View testID={partTestID(toast.testID(), "icon")} style={toastIconCell}>
                <Icon icon={entry().icon} size={18} tint={entry().tint()} />
              </View>
            )}
          </If>
        }
      >
        <Spinner
          testID={partTestID(toast.testID(), "spinner")}
          style={toastIconCell}
          diameter={18}
          tint={resolveSurface({ layer: "toast" }).ink}
        />
      </If>
    </If>
  );
}

/** What `ToastTitle` takes. */
export type ToastTitleProps = {
  /** The words; a live toast says its `title` here. */
  children?: JSX.Element;
};

/** A toast's title: the `label` size in the toast's ink, the first row of its text column. */
export function ToastTitle(props: ToastTitleProps) {
  const toast = ToastContext();
  const look = computed(() => lookClasses(toastTitle()));
  return (
    <Text
      testID={partTestID(toast.testID(), "title")}
      class={look().class}
      style={[toastTextCell(toast.hasIcon(), 1), look().rest]}
    >
      {props.children}
    </Text>
  );
}

/** What `ToastDescription` takes. */
export type ToastDescriptionProps = {
  /** The words; a live toast says its `description` here. */
  children?: JSX.Element;
};

/** A toast's description: the body size under its title, in the same column. */
export function ToastDescription(props: ToastDescriptionProps) {
  const toast = ToastContext();
  const look = computed(() => lookClasses(toastText()));
  return (
    <Text
      testID={partTestID(toast.testID(), "description")}
      class={joinClass(look().class, `text-pretty ${tabularNumerals}`)}
      style={[toastTextCell(toast.hasIcon(), 2), toastDescriptionInset, look().rest]}
    >
      {props.children}
    </Text>
  );
}

/** What `ToastProgress` takes. */
export type ToastProgressProps = {
  /** How full the bar is, 0 to 1; clamped on both ends. */
  progress: number;
};

/** A bar under a toast's text, 0 to 1, filled in the toast's type colour. */
export function ToastProgress(props: ToastProgressProps) {
  const toast = ToastContext();
  const track = computed(() => lookClasses(toastProgressTrack()));
  const fill = computed(() => lookClasses(toastProgressFill(toast.type())));
  return (
    <View
      testID={partTestID(toast.testID(), "progress")}
      class={track().class}
      style={[toastTextCell(toast.hasIcon(), 3), track().rest]}
    >
      <View
        // The fill's side follows the reading direction: `scaleX` turns about the bar's reading
        // start, the left edge left to right.
        class={joinClass("origin-left rtl:origin-right", fill().class)}
        style={{
          ...fill().rest,
          transform: [{ scaleX: Math.max(0, Math.min(1, props.progress)) }],
        }}
      />
    </View>
  );
}

/** What `ToastAction` takes: the words on the button, and what pressing it does. */
export type ToastActionProps = {
  /** The words on the button; a toast's dismissal reason when that button closes it. */
  label: string;
  /** Runs when it is pressed. */
  onPress: () => void;
};

/**
 * The action button of a toast (an Undo, a Retry): the theme's primary `Button`, sized by the
 * toast — the `md` step with a pointer, the small one on a touch screen (`sm`'s height, a hit
 * slop making the target 44) — in the column after the text.
 *
 * density: the pointer takes the button's `md` step with 10 points of side padding, the touch
 * screen its `sm` one; no `metrics.height` step is that pair (`sm` is 24/32, `md` 28/40, `lg`
 * 32/48).
 */
export function ToastAction(props: ToastActionProps) {
  const toast = ToastContext();
  return (
    <Button
      variant="default"
      size={pointer ? "md" : "sm"}
      style={[pointer ? toastActionInset() : undefined, toastTrailingCell(toast.hasIcon(), 1)]}
      onPress={props.onPress}
      testID={partTestID(toast.testID(), "action")}
    >
      {props.label}
    </Button>
  );
}

/** What `ToastClose` takes: its accessible label, and what its press does. */
export type ToastCloseProps = {
  /** Its accessible label; `ui.close` in the app's language when left out. */
  label?: string;
  onPress: () => void;
};

/** The close button of a toast (its cross), in the last column. */
export function ToastClose(props: ToastCloseProps) {
  const toast = ToastContext();
  const look = toastCloseLook();
  return (
    <View
      role="button"
      accessibilityLabel={props.label ?? t("ui.close")}
      onPress={props.onPress}
      hitSlop={feedback.touchSlop(CLOSE_SIDE)}
      testID={partTestID(toast.testID(), "close")}
      class={look.class}
      style={[toastTrailingCell(toast.hasIcon(), 2), look.style]}
      hoverStyle={look.hoverStyle}
      activeStyle={look.activeStyle}
      focusVisibleStyle={look.focusVisibleStyle}
    >
      <Icon icon={X} size={14} tint={resolveSurface({ layer: "toast" }).ink} />
    </View>
  );
}

/** The vertical edge a toaster sits on: `start` (the top) or `end` (the bottom). */
export type ToastSide = "start" | "end";

/** Where along that edge its toasts sit: `start`, `center` or `end`. */
export type ToastAlign = "start" | "center" | "end";

/**
 * What a toaster takes. The defaults are `side` `end`, `align` `end` in a window 700 points wide or
 * more and `center` in a narrower one, three toasts at once and four seconds each.
 */
export interface ToasterProps {
  /** The window's vertical edge: `start` (top) or `end` (bottom). */
  side?: ToastSide;
  /**
   * Where along that edge: `start`, `center` or `end`. Omitted, it is `end` in a window 700 points
   * wide or more and `center` in a narrower one.
   */
  align?: ToastAlign;
  /**
   * How many show at once (default 3). A new toast always shows at once; past the limit the oldest
   * steps out of sight, its timer still running, and comes back if a newer one leaves first.
   */
  maxVisible?: number;
  /** How long each stays, in milliseconds (default 4000); `Infinity` stays until dismissed. */
  duration?: number;
  /** Classes on the stack: its width, its gap. */
  class?: string | null;
  /** The stack's style, over the classes. */
  style?: StyleProp<ViewStyle>;
}

/**
 * A toaster of its own: its `toast` shows only in its `toaster`, with its own stack, its own
 * timers and its own placement. `toaster` is a component, so JSX needs a capitalized name:
 *
 * ```tsx
 * const { toast, toaster: UploadToaster } = createToaster({ side: "start" });
 * toast("Uploaded");
 * <UploadToaster />;
 * ```
 *
 * The module's own `toast` and `Toaster` are the default one, so a second `<Toaster/>` shows only
 * its own toasts.
 */
export function createToaster(props?: ToasterProps): {
  toast: ToastApi;
  toaster: Component<ToasterProps>;
} {
  const store = createStore(props ?? {});
  return {
    toast: createToast(store),
    toaster: (overrides: ToasterProps) => <ToasterView store={store} overrides={overrides} />,
  };
}

/** How many show at once, how long one stays, and how often the timers advance. */
const DEFAULT_LIMIT = 3;
const DEFAULT_DURATION = 4000;
const TICK = 50;

/** The module's toaster: `toast`, `Toaster` and `onToastEvent` are its own. */
const defaultStore = createStore({});

/** The default toaster: every `toast(...)` of this module shows here. Mount it once. */
export function Toaster(props: ToasterProps) {
  return <ToasterView store={defaultStore} overrides={props} />;
}

/**
 * Shows a toast and returns its id (`toast-1`, `toast-2`, …, or `options.id`). The same id
 * replaces the toast that held it. `toast.success` and the other types set `type`.
 */
export const toast: ToastApi = createToast(defaultStore);

/** Hears every push, present, end, removal and expand of the default toaster. Returns the unsubscribe. */
export function onToastEvent(listener: (event: ToastEvent) => void): () => void {
  defaultStore.listeners.add(listener);
  return () => defaultStore.listeners.delete(listener);
}

// Private helpers

/** What a part under a `Toast` reads from it: what it is about, its icon's column, its test id. */
interface ToastContextValue {
  type: () => ToastType | undefined;
  hasIcon: () => boolean;
  testID: () => string | undefined;
}

const ToastContext = context<ToastContextValue>({
  type: () => undefined,
  hasIcon: () => false,
  testID: () => undefined,
});

/** What one toast shows. The manager holds the id; this holds the words. */
interface ToastRecord {
  title: string;
  description?: string;
  type?: ToastType;
  action?: ToastActionOptions;
  closeButton?: ToastCloseOptions;
  progress?: number;
  /** Its own stay, when the push or an update gave it one. */
  timeout?: number;
  onDismiss?: (details: ToastDismissDetails) => void;
  testID?: string;
}

const kinds: Record<Exclude<ToastType, "loading">, { icon: IconNode; tint: () => string }> = {
  success: { icon: CircleCheck, tint: () => colors.success },
  error: { icon: CircleX, tint: () => colors.destructive },
  warning: { icon: TriangleAlert, tint: () => colors.warning },
  info: { icon: Info, tint: () => colors.info },
};

/** What one toaster owns: the manager holding its toasts, and the records of what they say. */
interface ToasterStore {
  defaults: ToasterProps;
  manager: ToastManager;
  shown: Signal<ToastEntry[]>;
  records: Signal<Record<string, ToastRecord>>;
  expanded: Signal<boolean>;
  /** Keyboard focus is inside the toaster: its timers stand still. */
  focused: Signal<boolean>;
  /** Why each showing toast was dismissed, until the manager reports it gone. */
  dismissals: Map<string, ToastDismissDetails>;
  /** Time left for a toast whose duration changed after it was pushed. */
  lingering: Map<string, number>;
  listeners: Set<(event: ToastEvent) => void>;
  /** How many show at once, and how long one stays: the toaster's own props, over its defaults. */
  limits: Signal<{ maxVisible: number; duration: number }>;
  count: number;
  ticking?: ReturnType<typeof setInterval>;
}

function createStore(defaults: ToasterProps): ToasterStore {
  return {
    defaults,
    manager: new ToastManager(),
    shown: signal<ToastEntry[]>([]),
    records: signal<Record<string, ToastRecord>>({}),
    expanded: signal(false),
    focused: signal(false),
    dismissals: new Map<string, ToastDismissDetails>(),
    lingering: new Map<string, number>(),
    listeners: new Set<(event: ToastEvent) => void>(),
    limits: signal({
      maxVisible: defaults.maxVisible ?? DEFAULT_LIMIT,
      duration: defaults.duration ?? DEFAULT_DURATION,
    }),
    count: 0,
  };
}

function emit(store: ToasterStore, event: ToastEvent) {
  for (const listener of store.listeners) listener(event);
}

function remember(store: ToasterStore, id: string, record: ToastRecord) {
  store.records.set({ ...store.records(), [id]: record });
}

function sync(store: ToasterStore) {
  store.shown.set(store.manager.visible(store.limits().maxVisible));
}

function timeoutOf(duration: number | undefined, fallback: number): number | undefined {
  const value = duration ?? fallback;
  return Number.isFinite(value) ? value : undefined;
}

/** Takes a toast out for good: its record goes, its `onDismiss` hears why, the log sees it. */
function finish(store: ToasterStore, id: string, details: ToastDismissDetails) {
  const record = store.records()[id];
  store.dismissals.delete(id);
  store.lingering.delete(id);
  const { [id]: _gone, ...rest } = store.records();
  store.records.set(rest);
  record?.onDismiss?.(details);
  emit(store, { phase: "removed", id });
}

/** Takes a toast away, recording why; the manager plays its exit. */
function dismiss(store: ToasterStore, id: string, details: ToastDismissDetails) {
  store.dismissals.set(id, details);
  store.manager.dismiss(id);
  run(store);
}

function update(store: ToasterStore, id: string, change: ToastUpdate): boolean {
  const record = store.records()[id];
  if (!record) return false;
  // nsh/base reads a toast's label when it shows, once. An update that changes the text needs
  // its own announcement; an unrelated change (a bar moving) must not repeat the old one.
  const before = [record.title, record.description].filter(Boolean).join(". ");
  const next: ToastRecord = { ...record };
  if (change.title !== undefined) next.title = change.title;
  if ("description" in change) {
    if (change.description) next.description = change.description;
    else delete next.description;
  }
  if ("type" in change) {
    if (change.type) next.type = change.type;
    else delete next.type;
  }
  if ("action" in change) {
    if (change.action) next.action = change.action;
    else delete next.action;
  }
  if ("closeButton" in change) {
    if (change.closeButton) next.closeButton = change.closeButton;
    else delete next.closeButton;
  }
  if ("progress" in change) {
    if (change.progress === null || change.progress === undefined) delete next.progress;
    else next.progress = change.progress;
  }
  if (change.duration !== undefined) {
    next.timeout = change.duration;
    if (Number.isFinite(change.duration)) store.lingering.set(id, change.duration);
    else store.lingering.delete(id);
  }
  remember(store, id, next);
  const after = [next.title, next.description].filter(Boolean).join(". ");
  if (after && after !== before) announce(after);
  return true;
}

function raise(store: ToasterStore, title: string, options?: ToastOptions): string {
  const id = options?.id ?? `toast-${++store.count}`;
  if (store.records()[id]) {
    store.dismissals.delete(id);
    store.lingering.delete(id);
  }
  const record: ToastRecord = { title, onDismiss: options?.onDismiss, testID: options?.testID };
  if (options?.description) record.description = options.description;
  if (options?.type) record.type = options.type;
  if (options?.action) record.action = options.action;
  if (options?.closeButton) record.closeButton = options.closeButton;
  if (typeof options?.progress === "number") record.progress = options.progress;
  if (typeof options?.duration === "number") record.timeout = options.duration;
  remember(store, id, record);
  if (record.type === "success") notificationHaptic("success");
  else if (record.type === "error") notificationHaptic("error");
  emit(store, { phase: "push", id });
  // Every toast enters the manager at once, so it shows at once; the same id replaces the toast
  // that held it and starts its wait again. Past `maxVisible` the oldest steps out of sight.
  store.manager.push(id, id, { timeout: timeoutOf(record.timeout, store.limits().duration) });
  run(store);
  return id;
}

function choose(store: ToasterStore, id: string, label: string) {
  store.records()[id]?.action?.onPress?.();
  dismiss(store, id, { reason: "action", actionLabel: label });
}

function createToast(store: ToasterStore): ToastApi {
  const api = ((title: string, options?: ToastOptions) => raise(store, title, options)) as ToastApi;
  api.success = (title, options) => raise(store, title, { ...options, type: "success" });
  api.error = (title, options) => raise(store, title, { ...options, type: "error" });
  api.warning = (title, options) => raise(store, title, { ...options, type: "warning" });
  api.info = (title, options) => raise(store, title, { ...options, type: "info" });
  api.loading = (title, options) => raise(store, title, { ...options, type: "loading" });
  api.update = (id, change) => update(store, id, change);
  api.dismiss = (id) => {
    if (id !== undefined) {
      dismiss(store, id, { reason: "imperative" });
      return;
    }
    for (const held of Object.keys(store.records())) {
      store.dismissals.set(held, { reason: "imperative" });
    }
    store.manager.dismissAll();
    run(store);
  };
  return api;
}

function tick(store: ToasterStore) {
  const paused = store.expanded() || store.focused();
  if (!paused) {
    for (const [id, left] of store.lingering) {
      if (left - TICK > 0) store.lingering.set(id, left - TICK);
      else {
        store.lingering.delete(id);
        store.manager.dismiss(id);
      }
    }
  }
  const advanced = store.manager.advance(paused);
  for (const id of advanced.presented) emit(store, { phase: "presented", id });
  for (const id of advanced.ending) emit(store, { phase: "ending", id });
  for (const gone of advanced.removed) {
    finish(store, gone.id, store.dismissals.get(gone.id) ?? { reason: "timeout" });
  }
  if (advanced.changed) sync(store);
  if (store.manager.isEmpty() && store.ticking !== undefined) {
    clearInterval(store.ticking);
    store.ticking = undefined;
  }
}

function run(store: ToasterStore) {
  sync(store);
  store.ticking ??= setInterval(() => tick(store), TICK);
}

/** The close button's accessible label: the app's own words first, then `ui.close`. */
function closeLabel(value: ToastCloseOptions | undefined): string | undefined {
  if (!value) return undefined;
  return value.label ?? t("ui.close");
}

/** The stack's anchor for a side and an alignment. */
type ToastAnchor =
  "topLeft" | "topCenter" | "topRight" | "bottomLeft" | "bottomCenter" | "bottomRight";

function toastAnchor(side: ToastSide, align: ToastAlign): ToastAnchor {
  const vertical = side === "end" ? "bottom" : "top";
  const horizontal = align === "start" ? "Left" : align === "end" ? "Right" : "Center";
  return `${vertical}${horizontal}` as ToastAnchor;
}

/** The edge a toast swipes toward: off the edge its toaster sits on. `nsh/base` takes one direction. */
function toastSwipeDirection(side: ToastSide): "up" | "down" {
  return side === "start" ? "up" : "down";
}

/** Where the overlay sits: its edge, its padding, and the keyboard's room below on the bottom. */
function toastOverlayEdge(side: ToastSide): ViewStyle {
  return side === "end"
    ? {
        bottom: 0,
        // The keyboard covers the home indicator, so its inset counts only while the keyboard is down.
        paddingBottom: keyboardFrame().height > 0 ? 16 : "calc(env(safe-area-inset-bottom) + 16px)",
        // Above the software keyboard: a toast that arrives while a field has it would otherwise
        // sit behind the keyboard. `marginBottom` rather than padding, so the space below the
        // stack stays the keyboard's own (a padding would paint the overlay's fill over it).
        marginBottom: "env(keyboard-inset-height)",
      }
    : {
        top: 0,
        // Below the hidden title bar's area, where the window controls sit over the overlay.
        paddingTop: `calc(env(safe-area-inset-top) + ${16 + titleBarInset("top")}px)`,
      };
}

/**
 * Counts a toaster by the props it is drawn with. Written where the view is drawn, so a toaster
 * that mounts after its toasts were raised counts those too; a `set` of the same limits is a no-op.
 */
function applyLimits(store: ToasterStore, maxVisible: number, duration: number) {
  const limits = store.limits();
  if (limits.maxVisible === maxVisible && limits.duration === duration) return;
  store.limits.set({ maxVisible, duration });
}

/** A toaster's own view: its stack, at its side and alignment of the window. */
function ToasterView(props: { store: ToasterStore; overrides: ToasterProps }) {
  const limit = () =>
    props.overrides.maxVisible ?? props.store.defaults.maxVisible ?? DEFAULT_LIMIT;
  const stay = () => props.overrides.duration ?? props.store.defaults.duration ?? DEFAULT_DURATION;
  const side = () => props.overrides.side ?? props.store.defaults.side ?? "end";
  const align = () =>
    props.overrides.align ??
    props.store.defaults.align ??
    (windowSize().width >= 700 ? "end" : "center");
  const skin = () => props.overrides.class ?? props.store.defaults.class;
  const inset = () => props.overrides.style ?? props.store.defaults.style;
  // The props this view is drawn with are what its stack counts by: a toast raised before it
  // mounts took the store's defaults, one raised after it takes these.
  applyLimits(props.store, limit(), stay());
  const newest = () => props.store.shown().findLast((entry) => entry.status !== "ending");
  const draw = () => {
    return (
      <Overlay
        style={{
          pointerEvents: "box-none",
          left: 0,
          right: 0,
          padding: 16,
          ...toastOverlayEdge(side()),
          alignItems:
            align() === "start" ? "flex-start" : align() === "end" ? "flex-end" : "center",
        }}
        onFocusIn={() => props.store.focused.set(true)}
        onFocusOut={() => props.store.focused.set(false)}
      >
        <ToastStack
          role="region"
          accessibilityLabel={t("ui.toast.notifications")}
          placement={toastAnchor(side(), align())}
          class={skin() ?? undefined}
          style={[{ width: 340, maxWidth: "100%" }, inset() ?? null]}
          onExpandedChange={({ expanded: open }) => {
            props.store.expanded.set(open);
            emit(props.store, { phase: "expanded", expanded: open });
          }}
          // A toast on its way out leaves Escape to what is under it.
          closeOnEscape={newest() !== undefined}
          onCancel={() => {
            const id = newest()?.id;
            if (id) dismiss(props.store, id, { reason: "escape" });
          }}
        >
          <Each of={props.store.shown()} key={(entry) => entry.id}>
            {(entry) => (
              <ToastItem
                store={props.store}
                entry={entry()}
                swipeDirection={toastSwipeDirection(side())}
              />
            )}
          </Each>
        </ToastStack>
      </Overlay>
    );
  };
  cleanup(registerLayer("toast", draw));
  // An open dialog's layer draws this overlay itself, above its card; the root copy stands down.
  return <>{() => (hasModalRoot() ? null : draw())}</>;
}

/** One toast in the stack: the look, the parts, and what its record says they show. */
function ToastItem(props: {
  store: ToasterStore;
  entry: ToastEntry;
  swipeDirection: "up" | "down";
}) {
  const record = (): ToastRecord => props.store.records()[props.entry.id] ?? { title: "" };
  const type = () => record().type;
  const progress = () => record().progress;
  const action = () => record().action;
  const close = () => closeLabel(record().closeButton);
  return (
    <Toast
      type={type()}
      testID={record().testID}
      transitionStatus={props.entry.status}
      accessibilityLabel={[record().title, record().description].filter(Boolean).join(". ")}
      onDismissRequest={() => dismiss(props.store, props.entry.id, { reason: "swipe" })}
      swipeDirection={props.swipeDirection}
      class={motionClass(["opacity", "transform"], motion.fast)}
      startingClass="opacity-0 translate-y-2"
      endingClass="opacity-0 scale-95"
      swipingClass="transition-none"
    >
      <ToastIcon />
      <ToastTitle>{record().title}</ToastTitle>
      <If when={record().description}>
        <ToastDescription>{record().description}</ToastDescription>
      </If>
      <If when={progress() !== undefined}>
        <ToastProgress progress={progress() ?? 0} />
      </If>
      <If when={action()}>
        <ToastAction
          label={action()!.label}
          onPress={() => choose(props.store, props.entry.id, action()!.label)}
        />
      </If>
      <If when={close()}>
        <ToastClose
          label={close()}
          onPress={() => dismiss(props.store, props.entry.id, { reason: "close-press" })}
        />
      </If>
    </Toast>
  );
}

/** A toast in the stack: the first column holds the icon over every row of text. */
const toastIconCell: ViewStyle = {
  gridColumnStart: 1,
  gridRowStart: 1,
  gridRowEnd: -1,
  alignSelf: "center",
};

/** The text column: the second when the toast keeps one for its icon, the first otherwise. */
function toastTextCell(hasIcon: boolean, row: number): ViewStyle {
  return {
    gridColumnStart: hasIcon ? 2 : 1,
    gridRowStart: row,
    marginStart: hasIcon ? 12 : 0,
    minWidth: 0,
  };
}

/** The columns after the text, over every row: the action's (`1`) and the close button's (`2`). */
function toastTrailingCell(hasIcon: boolean, column: 1 | 2): ViewStyle {
  return {
    gridColumnStart: (hasIcon ? 2 : 1) + column,
    gridRowStart: 1,
    gridRowEnd: -1,
    alignSelf: "center",
    marginStart: 12,
  };
}

/** The gap between a toast's description and its title. */
const toastDescriptionInset: ViewStyle = { marginTop: 2 };

/**
 * A toast (`nsh/base`'s `Toast`'s look): a grid on the toast layer (`resolveSurface({ layer: "toast" })`, a
 * popover's, as sonner draws it) — the icon's column, the text's, the action's, the close
 * button's — the theme's `popup.corner`, edge width following the surface's border (zero where
 * transparent), 12 by 14 points of padding. Its title takes `toastTitle`, its description
 * `toastText`. The fill, edge, corner and ink become classes (`lookClasses`), so an app's `class`
 * reaches them.
 */
function toastLook(hasIcon: boolean, face: ViewStyle): ViewStyle {
  const edge = face.borderColor;
  return {
    display: "grid",
    gridTemplateColumns: hasIcon ? "auto 1fr auto auto" : "1fr auto auto",
    gridTemplateRows: "auto auto auto",
    alignItems: "center",
    paddingVertical: 12,
    paddingHorizontal: 14,
    ...rounded(control("popup").corner),
    borderWidth: surfaceBorderWidth(typeof edge === "string" ? edge : undefined),
    ...face,
  };
}

/** A toast's title: 14 points semibold, in the overlay surface's ink. */
function toastTitle(): TextStyle {
  return { fontSize: font.size("label"), fontWeight: font.weight("title") };
}

/** A toast's description: the body role in the overlay surface's ink, its figures tabular. */
function toastText(): TextStyle {
  return { fontSize: font.size("body") };
}

/**
 * The size of a toast's action: 10 points of padding at its sides with a pointer (the `md`
 * button has 12), a capsule's own where the button is one; `sm` on a touch screen (its height, a hit slop making the target 44), so the
 * toast stays a compact row.
 *
 * density: the same step `ToastAction` takes (the `md` button with a pointer, `sm` on touch);
 * no `metrics.height` step is that pair.
 */
const toastActionInset = (): ViewStyle => ({
  paddingHorizontal: sidePadding(10, controlHeight.md, buttonCorner("md")),
});

/** The side of a toast's close button. */
const CLOSE_SIDE = 24;

/** A toast's close button (its cross): a circle 24 points across (the theme's
 * `radius-lg` corners, half its side in the NSH Gallery theme), bare until the
 * pointer is over it, sinking by `press.compactScale` while pressed (none with reduced
 * motion); keyboard focus `feedback.focusRing()`. */
function toastCloseLook() {
  const look = () =>
    lookClasses({
      width: CLOSE_SIDE,
      height: CLOSE_SIDE,
      alignItems: "center",
      justifyContent: "center",
      ...rounded(shape.container),
      ...pressTransition("background-color"),
    } as ViewStyle);
  // Read where the cross is drawn, so a theme switch redraws them.
  const hover = (): ViewStyle => feedback.hoverStyle("foreground");
  const active = (): ViewStyle =>
    feedback.press("ghost", { compact: true, ink: "foreground" }).activeStyle;
  return {
    get class(): string {
      return [
        look().class,
        lookClasses(hover(), "hover").class,
        lookClasses(active(), "active").class,
      ]
        .filter(Boolean)
        .join(" ");
    },
    get style(): ViewStyle | undefined {
      return look().rest;
    },
    get hoverStyle(): ViewStyle | undefined {
      return lookClasses(hover()).rest;
    },
    get activeStyle(): ViewStyle | undefined {
      return lookClasses(active()).rest;
    },
    get focusVisibleStyle(): ViewStyle {
      return feedback.focusRing();
    },
  };
}

/** The bar's track: the theme's `track` recipe, the `progress` slot's thin height. */
function toastProgressTrack(): ViewStyle {
  const h = control("progress").thinHeight;
  return {
    height: h,
    marginTop: 6,
    borderRadius: grooveRadius(h),
    overflow: "hidden",
    backgroundColor: control("track").face,
  };
}

/** The bar's fill: the success colour for a success toast, the theme's primary otherwise. */
function toastProgressFill(type: ToastType | undefined): ViewStyle {
  const h = control("progress").thinHeight;
  return {
    height: h,
    borderRadius: grooveRadius(h),
    backgroundColor: type === "success" ? colors.success : colors.primary,
  };
}
