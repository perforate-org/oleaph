// A short label for a count, a status or a category.

import { reduceMotion, split, Text, View, type ViewProps } from "nsh";

import {
  colors,
  control,
  font,
  motion,
  rounded,
  stroke,
  type Tone,
  toneColor,
  toneTint,
} from "../../lib/ui/theme";
import { joinClass, lookClasses } from "../../lib/ui/look";
import { cssMotion } from "../../lib/ui/motion";
import { CAPSULE_TEXT_CAP, capsuleHeight, sidePadding } from "../../lib/ui/sizes";
import { tabularNumerals } from "../../lib/ui/typography";
import { type Live, read } from "../../lib/ui/utils";

/** A badge's variants: `default`, the tone's tint; `outline`, an edge in the tone's color. */
export type BadgeVariant = "default" | "outline";

/** A badge's size: `sm` 18 points tall, `md` 20, `lg` 22. */
export type BadgeSize = "sm" | "md" | "lg";

/**
 * The props of `Badge`: the label and the tone, plus every view prop (`style`,
 * `class`, `testID`, the accessibility ones), spread on the capsule after
 * the badge's own.
 */
export type BadgeProps = Omit<ViewProps, "children"> & {
  /** The label: a word, a state, a count. */
  children: string;
  /** The tone of the word and its fill, `neutral` unless set; a function is read where the badge is drawn. */
  tone?: Live<Tone>;
  /** `default`: the tone's fill; `outline`: an edge in the tone's color under the word.
   * @default "default"
   */
  variant?: BadgeVariant;
  /** `md`: 20 points tall; `sm`: 18, to sit beside a smaller row (a tool card's 32 pt tile); `lg`: 22, for a larger label.
   * @default "md"
   */
  size?: BadgeSize;
};

/**
 * A small label in a capsule, after shadcn/ui's secondary badge: 20 points tall, flat, no shadow; a neutral
 * badge on a wash of grey in the text color, a toned one on its
 * tone's tint in the tone's color, and as `variant="outline"` an edge in
 * the tone's color. `size` is the bar's height: 20, 18 at `sm`, or 22 at `lg`. The
 * children are the label; `tone` is read where it is drawn, so a function
 * follows a value the app changes. The label follows the system text size
 * up to `CAPSULE_TEXT_CAP` and the capsule grows with it. Its fill, edge and
 * ink are classes, so an app's `class` restyles them; `style` goes over both.
 */
export function Badge(props: BadgeProps) {
  const [, rest] = split(props, ["children", "tone", "variant", "size", "class", "style"]);
  const tone = () => read(props.tone) ?? "neutral";
  const outline = () => props.variant === "outline";
  const size = () => badgeSizes[props.size ?? "md"];
  // The fill, edge and corner; the word's ink rides the same host, so an app's `text-*` wins.
  const look = () =>
    lookClasses({
      paddingHorizontal: sidePadding(size().pad, size().height, control("badge").corner),
      height: capsuleHeight(size().height, CAPSULE_TEXT_CAP),
      ...rounded(control("badge").corner),
      justifyContent: "center",
      backgroundColor: outline() ? "transparent" : toneTint(tone()),
      borderWidth: outline() ? stroke.control : 0,
      borderColor: outline() ? toneColor(tone()) : "transparent",
      // A change of tone (a window turning active) crosses over.
      transitionProperty: reduceMotion() ? "none" : "background-color, border-color, color",
      ...cssMotion(motion.instant),
    });
  // The word's ink rides the host, so an app's `text-*` wins over the look's. A neutral badge's
  // word is the text's, over a wash of grey that reads on a card and in a well alike.
  const ink = () =>
    lookClasses({ color: tone() === "neutral" ? colors.foreground : toneColor(tone()) });
  return (
    <View
      {...rest}
      class={joinClass(joinClass(look().class, ink().class), props.class)}
      style={[look().rest, props.style ?? null]}
    >
      <Text
        // The pill cannot grow far: the label follows the system size, but only so far, and the
        // capsule takes the same step so the word is never cut.
        class={tabularNumerals}
        maxFontSizeMultiplier={CAPSULE_TEXT_CAP}
        style={{
          fontSize: size().font,
          fontWeight: font.weight("label"),
          numberOfLines: 1,
        }}
      >
        {props.children}
      </Text>
    </View>
  );
}

// Private helpers

/**
 * A badge's height, label size and horizontal padding, by size. The 18 / 20 heights and 11 /
 * 12 labels sit between the theme's font roles: the bar stays a bar beside a row's smaller
 * tiles, so it does not follow the pointer density (`size="sm"` is the smaller of the two).
 */
const badgeSizes: Record<BadgeSize, { height: number; font: number; pad: number }> = {
  sm: { height: 18, font: 11, pad: 6 },
  md: { height: 20, font: 12, pad: 8 },
  // No theme step exists above the `md` badge: the `md`-to-`sm` step (2 points of height, 1 of
  // label, 2 of padding) is continued symmetrically for `lg`.
  lg: { height: 22, font: 13, pad: 10 },
};
