// A single-line or multiline text field.

import type { InputRef, InputStyle, ViewStyle } from "nsh";
import { signal, split } from "nsh";
import { Input as BaseInput, type InputProps as BaseInputProps } from "nsh/base";

import { control } from "../../lib/ui/theme";
import { fieldEdgeThickness } from "../../lib/ui/field-edge";
import {
  fieldFrame,
  fieldLook,
  type FieldLookOptions,
  type FieldSize,
  fieldSize,
  fieldText,
  fieldTextClass,
  type FieldVariant,
  keyboardAppearance,
} from "../../lib/ui/field-look";
import { controlAccessibilityState, joinFieldState, useFieldControl } from "../../lib/ui/field-state";
import { joinClass, lookClasses } from "../../lib/ui/look";
import { createRejectShake } from "../../lib/ui/motion";
import { type ChangeDetails, createControllable, inputSource } from "../../lib/ui/state";
import { read } from "../../lib/ui/utils";

/**
 * Why an `Input`'s text changed: typing or editing the text, `clearPress` from an `InputClear`, or
 * `escapeKey` from Escape in a filled control beside one.
 */
export type InputChangeReason = "inputChange" | "clearPress" | "escapeKey";

/**
 * `nsh/base`'s Input in the look of `inputLook`. Every base prop passes through; `class`, `style`,
 * `hoverStyle`, `focusStyle`, `focusWithinStyle` and `disabledStyle` go over the look's. The look's
 * face, edge, corners and ink are classes, so an app's `class` after them restyles them.
 *
 * One field, one line or several: with `multiline` the content starts at the top of a box at least
 * one line tall, and Return writes a line break. `grow` sizes that box from `onContentSizeChange`
 * (`grownFieldHeight`); without it, `fieldText` keeps only a least height and the app sets the rest.
 *
 * The software keyboard it raises wears the theme's appearance (`keyboardAppearance`), so a light
 * app does not raise a dark one; `ios={{ keyboardAppearance }}` overrides it. The keyboard's layout
 * (`keyboardType`) and its return key (`returnKeyType`) are the app's: a field for an email, a URL
 * or a number passes them, and `Input` never guesses one from a placeholder.
 */
export type InputProps = Omit<BaseInputProps, "readonly" | "onChange"> & {
  /**
   * The text changed: the text now, and why — `inputChange` for typing or editing the text,
   * `clearPress` from an `InputClear`, `escapeKey` from Escape beside one. The app's `value` makes
   * it controlled; without one the `Input` keeps the text itself, from `defaultValue`.
   */
  onValueChange?: (value: string, details: ChangeDetails<InputChangeReason>) => void;
  /** The text is not the user's to change: it lies flat on the quieter edge, still legible. */
  readOnly?: boolean;
  /** The id a `Label htmlFor` or a `FieldLabel` uses to focus this input. */
  id?: string;
  /** Default `default`: the field's fill and edge. `soft`: the theme's faint fill, no resting edge, the focus ring kept. `ghost`: nothing at rest, the focus ring kept.
   * @default "default"
   */
  variant?: FieldVariant;
  /** Edged in the danger tone, its focus edge too. A wrapping `Field` is invalid too.
   * @default false
   */
  invalid?: boolean;
  /** The field's step: `sm`, `md` or `lg`, matching a `Button` of the same size.
   * @default "md"
   */
  size?: FieldSize;
  /**
   * Multiline only. `true` grows with the text up to five lines; a number is that cap. The height
   * is set as the text reports it, with no transition, so reduced motion has nothing to turn off.
   * A `style` `height` still wins.
   */
  grow?: boolean | number;
  /**
   * Shakes the field each time this becomes a new number (a submit the value failed). `invalid`
   * only recolours the edge, so a second rejection has to change this. Less motion plays nothing.
   */
  reject?: number;
};

/** The room a multiline field keeps around the text it reports: padding above and below, and the
 * well's own edge. */
function multilineFieldPad(size?: FieldSize): number {
  const text = fieldText({ multiline: true, size });
  const room = (value: string | number | undefined) => (typeof value === "number" ? value : 0);
  return room(text.paddingTop) + room(text.paddingBottom) + fieldEdgeThickness(control("field"));
}

const DEFAULT_MAX_LINES = 5;

/**
 * How tall a multiline field is for a reported content height: the text plus `multilineFieldPad`,
 * and no taller than `maxLines` field-heights (five, about the notes a form keeps on screen).
 */
export function grownFieldHeight(
  contentHeight: number,
  maxLines = DEFAULT_MAX_LINES,
  size: FieldSize = "md",
): number {
  return Math.min(contentHeight + multilineFieldPad(size), maxLines * fieldSize(size).height);
}

/** A text field. The well and the text are `inputLook`. */
export function Input(props: InputProps) {
  const [, rest] = split(props, [
    "id",
    "ref",
    "variant",
    "invalid",
    "size",
    "readOnly",
    "class",
    "style",
    "hoverStyle",
    "focusStyle",
    "focusWithinStyle",
    "disabledStyle",
    "grow",
    "reject",
    "value",
    "defaultValue",
    "onValueChange",
    "accessibilityLabel",
    "accessibilityDescribedBy",
    "accessibilityState",
    "onContentSizeChange",
    "onFocus",
    "onBlur",
  ]);
  const text = createControllable<string, InputChangeReason>({
    get value() {
      return props.value;
    },
    defaultValue: props.defaultValue ?? "",
    onValueChange: (value, details) => props.onValueChange?.(value, details),
  });
  const focused = signal(false);
  const field = joinFieldState({
    invalid: () => !!props.invalid,
    disabled: () => !!props.disabled,
  });
  const fieldRef = signal<InputRef | undefined>(undefined);
  // A `FieldLabel` or a `Label htmlFor` names it; the app's own name wins.
  const fieldControl = useFieldControl(props, {
    focus: () => {
      if (!field.disabled()) fieldRef()?.focus();
    },
  });
  const look = inputLook({
    variant: () => props.variant,
    invalid: field.invalid,
    readOnly: () => !!props.readOnly,
    disabled: field.disabled,
    focused: () => focused(),
    multiline: () => !!props.multiline,
    size: () => props.size,
  });
  const contentHeight = signal(0);
  const shake = createRejectShake(() => props.reject);
  const grown = (): InputStyle | null => {
    const lines = props.grow === true ? DEFAULT_MAX_LINES : props.grow;
    if (!props.multiline || lines === undefined || lines === false || contentHeight() === 0)
      return null;
    return { height: grownFieldHeight(contentHeight(), lines, props.size) };
  };
  return (
    <BaseInput
      {...rest}
      ios={{ keyboardAppearance: keyboardAppearance(), ...props.ios }}
      ref={(input) => {
        fieldRef.set(input);
        if (typeof props.ref === "function") props.ref(input);
      }}
      disabled={field.disabled()}
      readonly={props.readOnly}
      value={text.value()}
      onChange={(event) =>
        text.setValue(event.value, { reason: "inputChange", source: inputSource() })
      }
      accessibilityLabel={fieldControl.label()}
      accessibilityDescribedBy={fieldControl.describedBy()}
      accessibilityState={controlAccessibilityState(field, props)}
      onFocus={() => {
        focused.set(true);
        props.onFocus?.();
      }}
      onBlur={() => {
        focused.set(false);
        props.onBlur?.();
      }}
      onContentSizeChange={(event) => {
        if (props.grow && props.multiline) contentHeight.set(event.size.height);
        props.onContentSizeChange?.(event);
      }}
      class={joinClass(look.class, props.class)}
      style={[look.style, grown(), shake.style(), props.style ?? null]}
      hoverStyle={[look.hoverStyle ?? null, props.hoverStyle ?? null]}
      focusStyle={[look.focusStyle, props.focusStyle ?? null]}
      focusWithinStyle={[look.focusWithinStyle, props.focusWithinStyle ?? null]}
      disabledStyle={props.disabledStyle ?? null}
    />
  );
}

// Private helpers

/**
 * A lone `<Input>`'s props (`<Input {...inputLook()} />`): the well and its states (`fieldLook`, with
 * the focus on the input itself) and the text in it (`fieldText`, its ink as a class).
 */
const textOptions = (o?: FieldLookOptions) => ({
  disabled: !!read(o?.disabled),
  multiline: !!read(o?.multiline),
  size: read(o?.size),
});

function inputLook(o?: FieldLookOptions) {
  const look = fieldLook({ ...o, focusState: "focus" });
  const text = () => fieldText(textOptions(o));
  const ink = () => fieldTextClass(textOptions(o));
  return {
    get class(): string {
      return joinClass(look.class, ink()) ?? "";
    },
    get style(): InputStyle {
      // A lone input is its own well: the text takes no `flex`, which a field's text has for the
      // parts beside it.
      return {
        ...lookClasses(fieldFrame(o)).rest,
        ...text(),
        flex: undefined,
        ...read(o?.style),
      } as InputStyle;
    },
    get hoverStyle(): ViewStyle | undefined {
      return look.hoverStyle;
    },
    get focusStyle(): ViewStyle {
      return look.focusStyle;
    },
    get focusWithinStyle(): ViewStyle {
      return look.focusWithinStyle;
    },
  };
}
