// A notice in the page that stays until its cause is gone.

import type { TextProps, TextStyle, ViewProps, ViewStyle } from "nsh";
import { context, split, Text, View } from "nsh";

import { colors, font, shape } from "../../lib/ui/theme";
import { Icon, type IconSource } from "../../lib/ui/icons";
import { joinClass, lookClasses, selectionClass } from "../../lib/ui/look";
import { density } from "../../lib/ui/sizes";
import { cardSurface } from "../../lib/ui/surface-look";
import { AsText } from "../../lib/ui/utils";

/** An alert's variants: `default`, the card's surface in the text color; `destructive`, the danger tone's ink. */
export type AlertVariant = "default" | "destructive";

/**
 * An alert's props: a notice for the whole of a page or a form, read out when it appears
 * (`role="alert"`). Besides `variant`, every `nsh` view prop passes through; `class`, `classList`
 * and `style` go over the look's.
 */
export type AlertProps = ViewProps & {
  /** Default `default`: the card's surface. `destructive` puts the notice in the danger tone.
   * @default "default"
   */
  variant?: AlertVariant;
  /** The notice's icon, drawn at the leading edge at 16 points in the notice's ink (`destructive`
   * puts it in the danger tone); left out, the notice has no icon column and its text takes the
   * whole width. */
  icon?: IconSource;
  /** Its texts are selected and copied together (default `true`); `false` leaves them to the platform, as a notice that reads as a control's label does.
   * @default true
   */
  selectable?: boolean;
};

/** An alert's title: one line, in the notice's ink. */
export type AlertTitleProps = TextProps;

/** An alert's note: a sentence, or the app's own blocks in a column. */
export type AlertDescriptionProps = ViewProps;

/**
 * A notice of the whole page or form, after shadcn/ui's `Alert`: the card's surface, a hairline
 * edge, the inset corners, an icon at the leading edge and the title with its note beside it.
 * `variant="destructive"` says the notice is about a failure, and the parts under it wear the
 * danger tone. `icon` is drawn by the notice at 16 points in its own ink; without one the notice
 * has no icon column.
 *
 * The notice is one selection: a drag or Select All takes its title and its note together, in the
 * primary's tint (`selectionClass`), and `selectable={false}` leaves the texts to the platform. An
 * icon and anything else the app draws are not text, so they never join it.
 */
export function Alert(props: AlertProps) {
  const [, rest] = split(props, [
    "variant",
    "icon",
    "selectable",
    "children",
    "class",
    "classList",
    "style",
  ]);
  const variant = () => props.variant ?? "default";
  const icon = () => props.icon !== undefined;
  // The notice's ground, edge and corners are classes, so an app's `class` restyles them.
  const look = () => lookClasses(alertLook.root(icon()));
  return (
    <AlertContext.Provider value={{ variant, icon }}>
      <View
        {...rest}
        role="alert"
        selectable={props.selectable ?? true}
        class={joinClass(joinClass(selectionClass, look().class), props.class)}
        classList={props.classList}
        style={[look().rest, props.style ?? null]}
      >
        <If when={icon()}>
          <Icon
            icon={props.icon!}
            size={alertIcon}
            tint={variant() === "destructive" ? colors.destructive : colors.cardForeground}
          />
        </If>
        {props.children}
      </View>
    </AlertContext.Provider>
  );
}

/** An alert's title, one line above its note: `destructive` puts it in the danger tone. */
export function AlertTitle(props: AlertTitleProps) {
  const alert = AlertContext();
  const [, rest] = split(props, ["children", "class", "classList", "style"]);
  const look = () => lookClasses(alertLook.title(alert.variant(), alert.icon()));
  return (
    <Text
      {...rest}
      class={joinClass(look().class, props.class)}
      classList={props.classList}
      style={[look().rest, props.style ?? null]}
    >
      {props.children}
    </Text>
  );
}

/**
 * An alert's note, under its title or, with none, beside the icon: a string is drawn in the note's
 * type and ink; anything else (a list of lines, a link) is laid out as given, a small gap apart, in
 * the ink the app gives it.
 */
export function AlertDescription(props: AlertDescriptionProps) {
  const alert = AlertContext();
  const [, rest] = split(props, ["children", "class", "classList", "style"]);
  // The note's ink rides its frame, so an app's `text-*` restyles the note; its size stays the
  // text's.
  const ink = () => lookClasses(alertLook.descriptionInk(alert.variant()));
  return (
    <View
      {...rest}
      class={joinClass(joinClass("text-pretty", ink().class), props.class)}
      classList={props.classList}
      style={[alertLook.descriptionFrame(alert.icon()), props.style ?? null]}
    >
      <AsText style={alertLook.descriptionText()}>{props.children}</AsText>
    </View>
  );
}

// Private helpers

/** What the parts under an `Alert` read from it. */
interface AlertContextValue {
  /** The notice's variant, which its texts wear. */
  variant: () => AlertVariant;
  /** Whether the notice draws an icon, and so keeps a column for it. */
  icon: () => boolean;
}

/**
 * The variant the parts under an `Alert` wear, and whether it has an icon column. shadcn hands
 * the variant down with CSS (the root's text color, which the title and the note inherit); a
 * native text inherits nothing, so the root hands it down itself.
 */
const AlertContext = context<AlertContextValue>({ variant: () => "default", icon: () => false });

/** The room inside an alert, and the gap between its icon and its text. */
const pad = 16;
const iconGap = 12;

/** How big an alert's icon is drawn: the step a note's glyph takes. */
const alertIcon = 16;

/** An alert's parts as the styles they wear. */
interface AlertLook {
  /** The surface: a grid of the icon's column and the text's (`hasIcon`), a hairline edge. */
  root(hasIcon: boolean): ViewStyle;
  /** The title's line: the text column of the first row, and its type. */
  title(variant: AlertVariant, hasIcon: boolean): TextStyle;
  /** The note's place: the text column, the row after the title's (beside the icon when there is
   * no title), its lines a gap apart. */
  descriptionFrame(hasIcon: boolean): ViewStyle;
  /** The note's ink, on its frame (a text inside inherits it). */
  descriptionInk(variant: AlertVariant): TextStyle;
  /** The note's type, for the text of a string note. */
  descriptionText(): TextStyle;
}

/**
 * An alert's look, after shadcn/ui's `Alert`: the card's surface with one hairline edge and the
 * theme's inset corners, padded 16 by 12, a grid of two columns — the icon at the leading edge,
 * the text beside it a gap of 12 apart — its title in the body's size and medium, and the note a
 * step down in the muted color. `destructive` puts the notice in the danger tone: the title and
 * the note on it. Without an icon the grid is one column and the text takes the whole width.
 */
const alertLook: AlertLook = {
  root: (hasIcon: boolean): ViewStyle => ({
    display: "grid",
    gridTemplateColumns: hasIcon ? "auto 1fr" : "1fr",
    columnGap: hasIcon ? iconGap : 0,
    rowGap: 2,
    alignItems: "start",
    paddingHorizontal: pad,
    paddingVertical: 12,
    ...cardSurface({ corner: shape.control }),
  }),
  title: (variant: AlertVariant, hasIcon: boolean): TextStyle => ({
    gridColumnStart: hasIcon ? 2 : 1,
    gridRowStart: 1,
    fontSize: density.body,
    fontWeight: font.weight("label"),
    color: variant === "destructive" ? colors.destructive : colors.cardForeground,
    numberOfLines: 1,
  }),
  descriptionFrame: (hasIcon: boolean): ViewStyle => ({
    // No row of its own, as shadcn's `col-start-2`: under a title it takes the next row, and
    // without one it sits beside the icon.
    gridColumnStart: hasIcon ? 2 : 1,
    display: "grid",
    rowGap: 4,
    justifyItems: "start",
  }),
  descriptionInk: (variant: AlertVariant): TextStyle => ({
    color: variant === "destructive" ? colors.destructive : colors.mutedForeground,
  }),
  descriptionText: (): TextStyle => ({
    fontSize: density.body,
  }),
};
