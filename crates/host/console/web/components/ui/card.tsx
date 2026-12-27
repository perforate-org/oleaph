// A framed block for one subject, with a header, content and a footer.

import type { TextProps, TextStyle, ViewProps, ViewStyle } from "nsh";
import { split, Text, View } from "nsh";

import { colors, font } from "../../lib/ui/theme";
import { joinClass, lookClasses, selectionClass } from "../../lib/ui/look";
import { density } from "../../lib/ui/sizes";
import { cardSurface } from "../../lib/ui/surface-look";

/**
 * A card: a flat surface holding related content, the way shadcn/ui's `Card`
 * does. Every `nsh` view prop passes through; `style` goes over the look's.
 * Compose it from `CardHeader` (its `CardTitle`, `CardDescription` and
 * `CardAction`), `CardContent` and `CardFooter`.
 */
export type CardProps = ViewProps;

/** The card's first block: its title, its description, and its action. */
export type CardHeaderProps = ViewProps & {
  /** The title and the description are one selection (default `true`), in the primary's tint; the
   * action is chrome and stays out of it. The card's body and footer hold the app's own content
   * (fields, sliders, a draggable view), which a selection would take drags from: the app marks
   * what in them selects.
   * @default true
   */
  selectable?: boolean;
};

/**
 * The card's title, drawn as text in the title's type. It reads as a heading to assistive
 * technologies (`role="header"` at `accessibilityLevel` 2): a card is a section of the page or the
 * window, so a screen reader can jump to it. A `role` or an `accessibilityLevel` the app gives
 * wins.
 */
export type CardTitleProps = TextProps;

/** A quieter line under the title. */
export type CardDescriptionProps = TextProps;

/** A control at the header's trailing edge (a button, a badge). */
export type CardActionProps = ViewProps;

/** The card's body. `flush` lets what it holds meet the card's side and bottom edges. */
export type CardContentProps = ViewProps & {
  /**
   * Drop the side padding and pull the body through the card's bottom padding, so a picture
   * meets the rim and the card's radius clips it. The header stays padded.
   */
  flush?: boolean;
};

/** The card's last row, for actions. */
export type CardFooterProps = ViewProps;

/** A card's surface: the theme's card face, its parts in a column. */
export function Card(props: CardProps) {
  const [, rest] = split(props, ["role", "class", "style", "children"]);
  const look = () => lookClasses(cardSurface());
  return (
    <View
      {...rest}
      role={props.role}
      class={joinClass(look().class, props.class)}
      style={[look().rest, cardLook.card, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

/** A card's header: `CardTitle`, `CardDescription` and `CardAction` inside it. */
export function CardHeader(props: CardHeaderProps) {
  const [, rest] = split(props, ["selectable", "style", "children"]);
  return (
    <View
      {...rest}
      selectable={props.selectable ?? true}
      class={joinClass(selectionClass, props.class)}
      style={[cardLook.header, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

/** A card's title, a heading at level 2 unless the app says otherwise. */
export function CardTitle(props: CardTitleProps) {
  const [own, rest] = split(props, ["role", "accessibilityLevel", "style", "children"]);
  const look = () => lookClasses(cardLook.title);
  return (
    <Text
      {...rest}
      role={own.role ?? "header"}
      accessibilityLevel={own.accessibilityLevel ?? 2}
      class={joinClass(look().class, props.class)}
      style={[look().rest, props.style ?? null]}
    >
      {props.children}
    </Text>
  );
}

/** A quieter line under a card's title. */
export function CardDescription(props: CardDescriptionProps) {
  const [, rest] = split(props, ["style", "children"]);
  const look = () => lookClasses(cardLook.description);
  return (
    <Text
      {...rest}
      class={joinClass(joinClass("text-pretty", look().class), props.class)}
      style={[look().rest, props.style ?? null]}
    >
      {props.children}
    </Text>
  );
}

/** A control at a card header's trailing edge. */
export function CardAction(props: CardActionProps) {
  const [, rest] = split(props, ["style", "children"]);
  return (
    <View {...rest} style={[cardLook.action, cardLook.chrome, props.style ?? null]}>
      {props.children}
    </View>
  );
}

/** A card's body. `flush` meets the card's side and bottom edges; the card clips to its radius. */
export function CardContent(props: CardContentProps) {
  const [, rest] = split(props, ["style", "children", "flush"]);
  return (
    <View
      {...rest}
      style={[cardLook.content, props.flush ? cardLook.contentFlush : null, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

/** A card's last row. */
export function CardFooter(props: CardFooterProps) {
  const [, rest] = split(props, ["style", "children"]);
  return (
    <View {...rest} style={[cardLook.footer, props.style ?? null]}>
      {props.children}
    </View>
  );
}

// Private helpers

/** The padding a card's parts keep from its edge, and the gap between them (reactive to theme switches). */
const pad = () => density.pad;
const gap = () => density.gap + 4;

/** The space between a card's title, description and action. */
const headGap = 6;

/** A card's surface, parts and action chrome as the styles they wear: spread each one. */
interface CardLook {
  /** The column its parts sit in, padded top and bottom and clipped to the surface's corners. */
  readonly card: ViewStyle;
  /** Title, description and action: title and description in the first column,
   * the action at the trailing edge of the first row. */
  readonly header: ViewStyle;
  /** The card's title: a step larger than body, semibold, the text colour. */
  readonly title: TextStyle;
  /** The line under the title: body size in the muted colour. */
  readonly description: TextStyle;
  /** The control at the trailing edge, beside title and description. */
  readonly action: ViewStyle;
  /** The action: a control, out of the header's selection. */
  readonly chrome: ViewStyle;
  /** What the card is about: a column of parts a `gap` apart. */
  readonly content: ViewStyle;
  /** A flush body meeting the card's side and bottom edges. */
  readonly contentFlush: ViewStyle;
  /** What goes under the content: a wrapping row, centred, `8` apart. */
  readonly footer: ViewStyle;
}

/**
 * A card's look, after shadcn/ui's secondary card and NSH Gallery's `Card`
 * (`cardSurface`): the theme's card finish — its ground, its edge where the
 * finish draws one, its shadow where one is stated — and the density's corners
 * (10 with a pointer, 16 on a touch screen); a column of parts a `gap` apart,
 * padded `density.pad` (14 / 16) at
 * the top and the bottom, each part padded by it on the sides. The header is
 * a grid of two columns: the title over the description in the first, the
 * action at the trailing edge spanning both. The title is `density.body + 2`
 * points, semibold; the description one step down in the muted colour.
 */
const cardLook: CardLook = {
  get card(): ViewStyle {
    return {
      paddingVertical: pad(),
      overflow: "hidden",
      gap: gap(),
      flexDirection: "column",
    };
  },
  get header(): ViewStyle {
    return {
      display: "grid",
      gridTemplateColumns: "1fr auto",
      gridAutoRows: "min-content",
      alignItems: "start",
      columnGap: 12,
      rowGap: headGap,
      paddingHorizontal: pad(),
    };
  },
  get title(): TextStyle {
    return {
      gridColumnStart: 1,
      // No type role has this size: the body size plus 2.
      fontSize: density.body + 2,
      fontWeight: font.weight("title"),
      color: colors.cardForeground,
    };
  },
  get description(): TextStyle {
    return {
      gridColumnStart: 1,
      fontSize: density.body,
      color: colors.mutedForeground,
    };
  },
  /** The action takes presses; it is not part of a copy of the title and the description. */
  get chrome(): ViewStyle {
    return { userSelect: "none" };
  },
  get action(): ViewStyle {
    return {
      gridColumnStart: 2,
      gridRowStart: 1,
      gridRowEnd: 3,
      justifySelf: "end",
      alignItems: "flex-end",
    };
  },
  get content(): ViewStyle {
    return {
      paddingHorizontal: pad(),
      gap: gap(),
      flexDirection: "column",
    };
  },
  get contentFlush(): ViewStyle {
    return { paddingHorizontal: 0, marginBottom: -pad() };
  },
  get footer(): ViewStyle {
    return {
      flexDirection: "row",
      flexWrap: "wrap",
      alignItems: "center",
      gap: 8,
      paddingHorizontal: pad(),
    };
  },
};
