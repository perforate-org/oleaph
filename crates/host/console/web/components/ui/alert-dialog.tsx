// The system's own alert, for a decision the app cannot go on without.

import type { JSX, Signal } from "nsh";
import { cleanup, context, effect, signal, untracked } from "nsh";
import {
  AlertDialog as BaseAlertDialog,
  type AlertDialogInput,
  type AlertDialogOptions,
  type AlertDialogRole,
} from "nsh/base";

import { type ButtonProps, type ButtonSize, triggerAction } from "./button";
import { type ChangeDetails, changeDetails, createOpenState, type OpenState } from "../../lib/ui/state";

/**
 * Why an alert's open state changed: pressed open by its trigger, closed with an action chosen
 * (`onAction` has its `id`), or dismissed without one.
 */
export type AlertDialogOpenChangeReason = "triggerPress" | "select" | "dismiss";

/**
 * The details of an action press: `reason` is `"select"`, and `value` is the text field's text
 * (`null` without one, or where the platform's alert has no field).
 */
export type AlertDialogActionDetails = ChangeDetails<"select"> & {
  value: string | null;
};

/**
 * The root: it owns whether the alert is open, what was chosen, and the text its parts registered.
 * `AlertDialogContent` shows the system's alert from that; choosing an action reports its `id`
 * (`onAction`); closing without one reports to `onOpenChange` alone.
 */
export type AlertDialogProps = {
  /** Controlled; leave it out and the root keeps the state (`defaultOpen`). */
  open?: boolean | null;
  defaultOpen?: boolean;
  children?: JSX.Element;
  onOpenChange?: (open: boolean, details: ChangeDetails<AlertDialogOpenChangeReason>) => void;
  /**
   * A button was pressed: its `id` (including `"cancel"` for `AlertDialogCancel`), and details with
   * the field's text as `value` (`null` without an `input`, or where the platform's alert has no
   * field). Dismissing without a button does not call it. A Promise it returns keeps the dialog
   * open and pending until it settles: resolved closes it, rejected leaves it open (the
   * platform's box having already closed is not shown again).
   */
  onAction?: (id: string, details: AlertDialogActionDetails) => unknown;
};

/**
 * The alert to show: what `nsh/base`'s `AlertDialogOptions` takes besides the content, which the
 * parts register. It is always an alert: it waits for one of its actions, and neither Escape nor a
 * press outside dismisses it.
 *
 * The box is the platform's (UIAlertController on iOS, NSAlert on macOS, this library's drawing of
 * the same box on the web, the platform dialog on Android). It shows plain text — a title, a message
 * and button labels — and at most one text field (`input`, where the platform's alert has one:
 * not on Windows or Linux); never views or icons, and an Android alert takes at most three buttons
 * (a fourth is dropped there). Reach for `Dialog` when the box has to hold the app's own content or
 * wear the app's look, and for `Sheet` with `role="alertdialog"` when the confirmation is a panel of
 * the app's own.
 */
export type AlertDialogContentProps = {
  /** A text field in an alert, its text reported as `onAction`'s `value`. */
  input?: AlertDialogInput | null;
  /** The parts that register what it shows: `AlertDialogTitle`, `AlertDialogAction`, … */
  children?: JSX.Element;
};

/**
 * Opens the alert: `Button`'s props without its press (the trigger's own press opens the alert).
 * A string child wears a `Button`; an `icon` with no children draws the square icon button a
 * heading holds, named by `accessibilityLabel`. Any other element presses where it lies, and keeps
 * its own look and press, so the button props do not reach it; `class`, `classList`, `style`,
 * `testID` and the accessibility props land on whichever node the child is.
 */
export type AlertDialogTriggerProps = Omit<ButtonProps, "children" | "onPress" | "size"> & {
  /** A `Button`'s size, for the string child's button or the icon-only square. */
  size?: ButtonSize;
  children?: string | JSX.Element;
};

/**
 * One button of the alert. `id` is what `onAction` reports (the app's name, not the label);
 * `role` is what the button means, and the platform places and draws it by that (`cancel` on its
 * own, `destructive` in red where the platform has red).
 */
export type AlertDialogActionProps = {
  id: string;
  role?: AlertDialogRole;
  /** The button's text; the `id` when it is left out. */
  children?: string;
};

/** The cancel button: an `AlertDialogAction` with `role="cancel"` (its `id` defaults to `"cancel"`). */
export type AlertDialogCancelProps = {
  id?: string;
  children?: string;
};

/** What an action means to the platform (its `role`), from `nsh/base`. */
export type { AlertDialogRole };

/** shadcn's header block: it draws nothing, the system's box draws the title and the message. */
export type AlertDialogHeaderProps = {
  children?: JSX.Element;
};

/** shadcn's footer block: it draws nothing, and the buttons stay in the order they are given. */
export type AlertDialogFooterProps = {
  children?: JSX.Element;
};

/** The alert's title. Its string child is what the system's box shows above the message. */
export type AlertDialogTitleProps = {
  children?: string;
};

/** The alert's message, under the title. */
export type AlertDialogDescriptionProps = {
  children?: string;
};

/** The root of an alert's parts: the open state, and what its parts registered to show. */
export function AlertDialog(props: AlertDialogProps) {
  const state = createOpenState<AlertDialogOpenChangeReason>({
    get open() {
      return props.open;
    },
    defaultOpen: props.defaultOpen,
    onOpenChange: props.onOpenChange,
  });
  const title = signal<(() => string | null) | null>(null);
  const description = signal<(() => string | null) | null>(null);
  const actions = signal<AlertAction[]>([]);
  // The box this root has on screen, if one is: the platform shows one at a time, so a page that
  // renders these parts again while it is open does not stack a second box on the first — while two
  // roots opened together each ask for their own.
  const showing = signal<string | null>(null);
  const pending = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  effect(() => {
    if (!state.open()) pending.set(false);
  });
  return (
    <AlertDialogContext.Provider
      value={{
        ...state,
        showing,
        pending,
        title: () => title()?.() ?? null,
        description: () => description()?.() ?? null,
        actions: () => actions(),
        registerTitle: (read) => title.set(read),
        registerDescription: (read) => description.set(read),
        // In the order the parts register: a re-render of one keeps its place, and notifies
        // nothing when it says the same thing.
        registerAction: (action) => {
          actions.update((list) => {
            const at = list.findIndex((found) => found.id === action.id);
            if (at >= 0 && sameAction(list[at]!, action)) return list;
            const next = list.slice();
            if (at >= 0) next[at] = action;
            else next.push(action);
            return next;
          });
        },
        forgetAction: (id) => {
          actions.update((list) => {
            const at = list.findIndex((found) => found.id === id);
            if (at < 0) return list;
            const next = list.slice();
            next.splice(at, 1);
            return next;
          });
        },
        settle: (action, value, clear) => {
          if (pending()) return;
          if (action === null) {
            clear();
            if (state.open()) state.setOpen(false, { reason: "dismiss" });
            return;
          }
          const close = () => {
            clear();
            if (state.open()) state.setOpen(false, { reason: "select" });
          };
          let result: unknown;
          try {
            result = props.onAction?.(action, {
              ...changeDetails<"select">({ reason: "select" }),
              value,
            });
          } catch (error) {
            close();
            throw error;
          }
          if (!isThenable(result)) {
            close();
            return;
          }
          pending.set(true);
          let settled = false;
          const finish = (ok: boolean) => {
            if (settled) return;
            settled = true;
            if (!alive) return;
            pending.set(false);
            // On rejection the root stays open; its box is the platform's and has already closed,
            // so it is not shown again until the app closes and reopens the dialog.
            if (ok) close();
          };
          result.then(
            () => finish(true),
            () => finish(false),
          );
        },
      }}
    >
      {props.children}
    </AlertDialogContext.Provider>
  );
}

/** Opens the alert. */
export function AlertDialogTrigger(props: AlertDialogTriggerProps) {
  const ctx = useAlertDialog();
  return triggerAction(props, () => ctx.setOpen(true, { reason: "triggerPress" }), ctx.open);
}

/**
 * Shows the system's alert while the root is open, from what the parts registered, and reports
 * what it resolved with. It draws nothing itself: the platform draws the box. A box that is
 * already on screen is not shown twice — the same alert (its title, message and buttons) stays
 * one box, so a page that renders these parts again while it is open stacks nothing.
 */
export function AlertDialogContent(props: AlertDialogContentProps) {
  const ctx = useAlertDialog();
  const showing = signal(false);
  effect(() => {
    if (!ctx.open()) {
      if (untracked(showing)) {
        showing.set(false);
        ctx.showing.set(null);
      }
      return;
    }
    if (ctx.pending() || untracked(showing)) return;
    const options: AlertDialogOptions = {
      title: ctx.title(),
      description: ctx.description(),
      actions: ctx.actions().map((action) => ({
        id: action.id,
        label: action.label(),
        role: action.role,
      })),
      input: props.input,
    };
    // A page can render these parts again with the alert already open — a stage that rebuilds its
    // children on every change does — and that part must not stack a second box on the first.
    const key = boxKey(options);
    if (untracked(ctx.showing) === key) return;
    const clear = () => {
      showing.set(false);
      if (untracked(ctx.showing) === key) ctx.showing.set(null);
    };
    ctx.showing.set(key);
    showing.set(true);
    BaseAlertDialog.show(options)
      .then(({ action, value }) => {
        ctx.settle(action ?? null, value ?? null, clear);
      })
      .catch((error: unknown) => {
        clear();
        // `nsh/base` rejects a box it cannot show (no actions, or an `input` where the box has no
        // field): the app's own bug, thrown rather than reported as a dismissal it never made.
        throw error;
      });
  });
  // The parts draw nothing; rendering them is what registers the title, the message and the
  // buttons. As the app wrote them, not in a fragment: on the web a component's fragment is
  // rendered outside its provider, and the parts would not find the root.
  return props.children ?? null;
}

/** One button of the alert: it registers its `id`, label and `role`, and draws nothing. */
export function AlertDialogAction(props: AlertDialogActionProps) {
  const ctx = useAlertDialog();
  const id = props.id;
  // children-lint: a string the box lists, never drawn; read when a box shows.
  const label = () => props.children ?? id;
  ctx.registerAction({ id, label, role: props.role });
  cleanup(() => ctx.forgetAction(id));
  return null;
}

/** The cancel button: `role="cancel"`, `id` `"cancel"` unless the app names another. */
export function AlertDialogCancel(props: AlertDialogCancelProps) {
  return (
    <AlertDialogAction id={props.id ?? "cancel"} role="cancel">
      {props.children}
    </AlertDialogAction>
  );
}

/** The header block of shadcn's composition: it draws nothing, and its parts keep their place. */
export function AlertDialogHeader(props: AlertDialogHeaderProps) {
  useAlertDialog();
  return props.children ?? null;
}

/** The footer block of shadcn's composition: it draws nothing, and the buttons keep their order. */
export function AlertDialogFooter(props: AlertDialogFooterProps) {
  useAlertDialog();
  return props.children ?? null;
}

/** The title the system's box shows. It draws nothing itself. */
export function AlertDialogTitle(props: AlertDialogTitleProps) {
  const ctx = useAlertDialog();
  // children-lint: a string the box shows, never drawn; read when a box shows.
  ctx.registerTitle(() => props.children ?? null);
  cleanup(() => ctx.registerTitle(null));
  return null;
}

/** The message the system's box shows under the title. It draws nothing itself. */
export function AlertDialogDescription(props: AlertDialogDescriptionProps) {
  const ctx = useAlertDialog();
  // children-lint: a string the box shows, never drawn; read when a box shows.
  ctx.registerDescription(() => props.children ?? null);
  cleanup(() => ctx.registerDescription(null));
  return null;
}

// Private helpers

type AlertAction = { id: string; label: () => string; role?: AlertDialogRole };

type AlertDialogContextValue = OpenState<AlertDialogOpenChangeReason> & {
  /** The box this root has on screen (`boxKey`), if one is. */
  showing: Signal<string | null>;
  /** An `onAction` Promise is still running: the dialog is open and takes no other action. */
  pending: Signal<boolean>;
  title: () => string | null;
  description: () => string | null;
  actions: () => AlertAction[];
  registerTitle: (read: (() => string | null) | null) => void;
  registerDescription: (read: (() => string | null) | null) => void;
  registerAction: (action: AlertAction) => void;
  forgetAction: (id: string) => void;
  /** The system's answer: report it, and close once its handler settles. */
  settle: (action: string | null, value: string | null, clear: () => void) => void;
};

const AlertDialogContext = context<AlertDialogContextValue | null>(null);

function useAlertDialog() {
  const ctx = AlertDialogContext();
  if (!ctx) throw new Error("AlertDialog parts must be used within <AlertDialog>");
  return ctx;
}

/** What makes a box "the same alert": everything it shows. */
const boxKey = (options: AlertDialogOptions) =>
  JSON.stringify([
    options.title,
    options.description,
    options.input,
    (options.actions ?? []).map((action) => [action.id, action.label, action.role]),
  ]);

const sameAction = (a: AlertAction, b: AlertAction) => a.id === b.id && a.role === b.role;

const isThenable = (value: unknown): value is PromiseLike<unknown> =>
  value != null && typeof (value as { then?: unknown }).then === "function";
