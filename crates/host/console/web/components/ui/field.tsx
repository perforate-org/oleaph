// A form control with its label, description and error.

import type { JSX, TextProps, TextStyle, ViewProps, ViewStyle } from "nsh";
import { cleanup, computed, context, fontScale, signal, split, Text, View } from "nsh";

import { colors, font, stroke } from "../../lib/ui/theme";
import { disabledClass } from "../../lib/ui/feedback";
import {
  FieldStateProvider,
  type JoinedFieldState,
  joinFieldState,
  pressLabelTarget,
  useFieldDescribe,
  useFieldState,
  useLabelPublish,
} from "../../lib/ui/field-state";
import { inkClass, joinClass } from "../../lib/ui/look";
import { controlSize, density, narrowWindow } from "../../lib/ui/sizes";
import { AsText } from "../../lib/ui/utils";

/**
 * How a field lays its label and its control out: `vertical` (the label over
 * the control), `horizontal` (beside it, the label taking the room the
 * control leaves) or `responsive` (vertical in a narrow window — a phone, or
 * a narrow desktop one — or with large text, horizontal otherwise).
 */
export type FieldOrientation = "vertical" | "horizontal" | "responsive";

/** A legend's type: `legend` over a set of fields, one step smaller as `label` over a group of choices. */
export type FieldLegendVariant = "legend" | "label";

/** A set of related fields, under its `FieldLegend`. Every view prop passes through. */
export type FieldSetProps = ViewProps;

/**
 * A set's legend, `variant="legend"` (default) over a set of fields or
 * `variant="label"` over a group of choices.
 */
export type FieldLegendProps = TextProps & {
  /** Default `legend`; `label` is one step smaller.
   * @default "legend"
   */
  variant?: FieldLegendVariant;
};

/** A group of fields in a set. Every view prop passes through. */
export type FieldGroupProps = ViewProps;

/** A field: its label and its control. */
export type FieldProps = ViewProps & {
  /** Default `vertical`; `responsive` is vertical in a narrow window or with large text, horizontal otherwise.
   * @default "vertical"
   */
  orientation?: FieldOrientation;
  /** The field's value does not pass the app's checks: its label, title and description take the danger tone, and its controls become invalid.
   * @default false
   */
  invalid?: boolean;
  /** The field cannot be used: its label, title and description dim, and its controls become disabled.
   * @default false
   */
  disabled?: boolean;
};

/** A label and its description, beside a control in a horizontal field. */
export type FieldContentProps = ViewProps;

/**
 * A field's label. Its press activates the control `htmlFor` names, or the field's one control
 * when `htmlFor` is left out, and its text is that control's name for screen readers, where the
 * control's host takes one: not `nsh/base`'s `ToggleGroup`, whose group has no name prop.
 */
export type FieldLabelProps = TextProps & {
  /** The `id` of the control this label activates. Without one, a field with exactly one control is targeted. */
  htmlFor?: string;
};

/** A title over a group of choices, where the label is not one control's. */
export type FieldTitleProps = TextProps;

/** A quieter line under a label: what the field expects. It describes the field's controls for screen readers, after their names, through `accessibilityDescribedBy`: every field control takes it, but `ToggleGroup`, whose group has no such prop (`field.md` lists them). */
export type FieldDescriptionProps = TextProps;

/** A hairline between fields, or a hairline broken by a word. */
export type FieldSeparatorProps = ViewProps;

/** A field's error messages, read out where the platform does it by itself. While the field is invalid it describes the field's controls for screen readers, on the same controls a description reaches. */
export type FieldErrorProps = ViewProps & {
  /** The messages to show when `children` says nothing; a repeated message shows once. */
  errors?: Array<{ message?: string } | undefined>;
};

/** A set of related fields. Its `FieldLegend` names it for screen readers; an app's own
 * `accessibilityLabel` wins. */
export function FieldSet(props: FieldSetProps) {
  const [, rest] = split(props, ["class", "classList", "style", "children", "accessibilityLabel"]);
  const legend = signal<string | null>(null);
  return (
    <FieldSetContext.Provider value={{ setLegend: (text) => legend.set(text) }}>
      <View
        {...rest}
        role="group"
        accessibilityLabel={props.accessibilityLabel ?? legend() ?? undefined}
        class={props.class}
        classList={props.classList}
        style={[fieldFamilyLook.set, props.style ?? null]}
      >
        {props.children}
      </View>
    </FieldSetContext.Provider>
  );
}

/** A set's legend: `variant="legend"` (default) or `variant="label"`. Its text names the set. */
export function FieldLegend(props: FieldLegendProps) {
  const [, rest] = split(props, ["variant", "class", "classList", "style", "children"]);
  const set = FieldSetContext();
  cleanup(() => set?.setLegend(null));
  return (
    <Text
      {...rest}
      class={joinClass(inkClass(colors.foreground), props.class)}
      classList={props.classList}
      style={[fieldFamilyLook.legend(props.variant ?? "legend"), props.style ?? null]}
    >
      {(() => {
        // Read once, where it is drawn: a legend that is `t("…")` is read again when the locale
        // changes, and the set's name follows it.
        const text = props.children;
        set?.setLegend(typeof text === "string" ? text : null);
        return text;
      })()}
    </Text>
  );
}

/** A group of fields in a set. */
export function FieldGroup(props: FieldGroupProps) {
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  return (
    <View
      {...rest}
      class={props.class}
      classList={props.classList}
      style={[fieldFamilyLook.group, props.style ?? null]}
    >
      {props.children}
    </View>
  );
}

/** The text size above which a `responsive` field stacks: NSH's advice for a label and its value. */
const STACK_TEXT_SCALE = 1.3;

/** A field: a label and its control, `vertical` unless `orientation` says otherwise. */
export function Field(props: FieldProps) {
  const [, rest] = split(props, [
    "orientation",
    "invalid",
    "disabled",
    "class",
    "classList",
    "style",
    "children",
  ]);
  // Read where it is drawn, so a field that turns horizontal follows `orientation`.
  const horizontal = () => {
    const orientation = props.orientation ?? "vertical";
    if (orientation !== "responsive") return orientation === "horizontal";
    return !narrowWindow() && fontScale() <= STACK_TEXT_SCALE;
  };
  return (
    <FieldStateProvider
      horizontal={horizontal}
      invalid={() => !!props.invalid}
      disabled={() => !!props.disabled}
    >
      <View
        {...rest}
        role="group"
        class={props.class}
        classList={props.classList}
        style={[fieldFamilyLook.field(horizontal()), props.style ?? null]}
      >
        {props.children}
      </View>
    </FieldStateProvider>
  );
}

/** A label and its description, beside the control in a horizontal field. */
export function FieldContent(props: FieldContentProps) {
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  // A label inside the content is already in a column: it takes the width it
  // is given, not the room a control leaves.
  const field = useFieldState();
  return (
    <FieldStateProvider
      horizontal={() => false}
      invalid={() => field.invalid()}
      disabled={() => field.disabled()}
      target={field.target}
      describes={field.describes}
    >
      <View
        {...rest}
        class={props.class}
        classList={props.classList}
        style={[fieldFamilyLook.content, props.style ?? null]}
      >
        {props.children}
      </View>
    </FieldStateProvider>
  );
}

/** A field's label: it takes the room the control leaves in a horizontal field, and names its control. */
export function FieldLabel(props: FieldLabelProps) {
  const [, rest] = split(props, ["class", "classList", "style", "children", "htmlFor", "onPress"]);
  // Read here, where the label is drawn: a window that crosses 600 points moves it.
  const field = joinFieldState({});
  /** The control the label names: `htmlFor`'s, or the field's one control. */
  const target = () => {
    if (props.htmlFor) return props.htmlFor;
    const ids = field.target?.ids() ?? [];
    return ids.length === 1 ? ids[0] : undefined;
  };
  // Its text is the control's name, published live: a control mounted after the label, or one
  // that takes its `id` later, is named all the same.
  const kids = computed(() => props.children);
  useLabelPublish(target, () => {
    const now = kids();
    return typeof now === "string" ? now : undefined;
  });
  return (
    <Text
      {...rest}
      onPress={(event) => {
        const named = target();
        if (named) pressLabelTarget(named);
        props.onPress?.(event);
      }}
      class={joinClass(fieldStateClass(colors.foreground, field), props.class)}
      classList={props.classList}
      style={[
        field.horizontal() ? fieldFamilyLook.labelInRow : fieldFamilyLook.title,
        props.style ?? null,
      ]}
    >
      {kids()}
    </Text>
  );
}

/** A title over a group of choices. */
export function FieldTitle(props: FieldTitleProps) {
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  return (
    <Text
      {...rest}
      class={joinClass(fieldStateClass(colors.foreground, useFieldState()), props.class)}
      classList={props.classList}
      style={[fieldFamilyLook.title, props.style ?? null]}
    >
      {props.children}
    </Text>
  );
}

/** A quieter line under a label: it describes the field's controls for screen readers, on the controls a description reaches. */
export function FieldDescription(props: FieldDescriptionProps) {
  const [, rest] = split(props, ["class", "classList", "style", "children", "ref"]);
  const describe = useFieldDescribe("description");
  return (
    <Text
      {...rest}
      ref={(view) => {
        describe(view);
        if (typeof props.ref === "function") props.ref(view);
      }}
      class={joinClass(
        joinClass("text-pretty", fieldStateClass(colors.mutedForeground, useFieldState())),
        props.class,
      )}
      classList={props.classList}
      style={[fieldFamilyLook.description, props.style ?? null]}
    >
      {props.children}
    </Text>
  );
}

/** A hairline between fields; with children, a hairline broken by its word. */
export function FieldSeparator(props: FieldSeparatorProps) {
  const [, rest] = split(props, ["class", "classList", "style", "children"]);
  const kids = computed(() => props.children);
  return (
    <View
      {...rest}
      class={joinClass(inkClass(colors.mutedForeground), props.class)}
      classList={props.classList}
      style={[fieldFamilyLook.separator, props.style ?? null]}
    >
      <If when={kids() != null} else={separatorLine()}>
        {separatorLine()}
        <Text style={fieldFamilyLook.separatorText}>{kids()}</Text>
        {separatorLine()}
      </If>
    </View>
  );
}

/** A field's error: `errors`' messages, or `children`; read out by the platform where it can. */
export function FieldError(props: FieldErrorProps) {
  const [, rest] = split(props, [
    "class",
    "classList",
    "style",
    "children",
    "errors",
    "ref",
    "accessibilityLiveRegion",
  ]);
  const describe = useFieldDescribe("error");
  /** The distinct messages, in the order they came. */
  const messages = () => {
    const seen = new Set<string>();
    for (const error of props.errors ?? []) if (error?.message) seen.add(error.message);
    return [...seen];
  };
  const kids = computed(() => props.children);
  const content = (): JSX.Element => {
    const next = kids();
    if (next != null) return <AsText style={fieldFamilyLook.errorText}>{next}</AsText>;
    const list = messages();
    if (list.length === 1) return <Text style={fieldFamilyLook.errorText}>{list[0]}</Text>;
    return (
      <Each of={list} key={(message: string) => message}>
        {(message) => (
          <View style={fieldFamilyLook.errorRow}>
            <Text style={fieldFamilyLook.errorText}>•</Text>
            <Text style={fieldFamilyLook.errorMessage}>{message()}</Text>
          </View>
        )}
      </Each>
    );
  };
  return (
    <If when={kids() != null || messages().length > 0}>
      <View
        {...rest}
        ref={(view) => {
          describe(view);
          if (typeof props.ref === "function") props.ref(view);
        }}
        role="alert"
        accessibilityLiveRegion={props.accessibilityLiveRegion ?? "polite"}
        // The ink on the box, so every line inherits it and the app's class over it wins.
        class={joinClass(`text-pretty ${inkClass(colors.destructive)}`, props.class)}
        classList={props.classList}
        style={[fieldFamilyLook.error, props.style ?? null]}
      >
        {content()}
      </View>
    </If>
  );
}

// Shared field primitives

/** The ink and fade a field family's text part wears, as classes: the danger tone when the field is
 * invalid, the part's own colour otherwise, faded to the theme's content opacity while the field is
 * disabled. A part's `Text` has no disabled state of its own (the field around it has), so the class
 * is read where the part is drawn and changes with the field. */
function fieldStateClass(color: string, state?: JoinedFieldState): string {
  const off = !!state?.disabled();
  const ink = !off && state?.invalid() ? colors.destructive : color;
  const fade = off ? disabledClass("") : undefined;
  return joinClass(inkClass(ink), fade) ?? "";
}

/** The label style a look wears. */
function fieldStateTextLabel(): TextStyle {
  return {
    fontSize: controlSize.label,
    fontWeight: font.weight("label"),
  };
}

/** A `Field`'s parts as the styles they wear: spread each one. */
interface FieldFamilyLook {
  /** The set of fields: a column, 16 points apart. */
  readonly set: ViewStyle;
  /** A group of fields in a set: a column, 16 points apart too, its fields stretched across. */
  readonly group: ViewStyle;
  /** A field: `horizontal` puts the label and the control on one row. */
  field(horizontal: boolean): ViewStyle;
  /** The label and its description beside a control: a column that takes the room left. */
  readonly content: ViewStyle;
  /** A set's legend, one step larger than a field's label. */
  legend(variant: FieldLegendVariant): TextStyle;
  /** A control's label, in the vertical look (as wide as its text). */
  readonly title: TextStyle;
  /** A field's label in a row: as wide as its text, never squeezed thinner than it (the control
   * beside it takes the room left, `content`'s `minWidth: 0`), which on a narrow phone would cut
   * it mid-word. */
  readonly labelInRow: TextStyle;
  readonly description: TextStyle;
  readonly separator: ViewStyle;
  readonly separatorLine: ViewStyle;
  readonly separatorLineClass: string;
  readonly separatorText: TextStyle;
  readonly error: ViewStyle;
  readonly errorRow: ViewStyle;
  readonly errorText: TextStyle;
  /** An error's message beside its bullet: it wraps rather than running past the field, which a
   * long sentence would in a narrow window (`flexShrink: 1`, `minWidth: 0`). */
  readonly errorMessage: TextStyle;
}

/**
 * A field family's look, after shadcn/ui's secondary `Field`, written from the
 * theme's roles: a set of fields 16 points apart under its legend (a step
 * larger than a label, in the text colour, medium weight), each field a label
 * and its control 8 points apart (`vertical`) or 12 points apart and on one
 * row (`horizontal`), and a description and an error in the quieter size
 * (`density.note`) — the description muted, the error in the danger tone. A
 * separator is a hairline, or a hairline broken by its label. `responsive`
 * reads the window through `narrowWindow` and the text size, so it is vertical
 * below 600 points or over `STACK_TEXT_SCALE`, and horizontal otherwise.
 */
const fieldFamilyLook: FieldFamilyLook = {
  get set(): ViewStyle {
    return {
      flexDirection: "column",
      gap: 16,
      width: "100%",
    };
  },
  get group(): ViewStyle {
    return {
      flexDirection: "column",
      alignItems: "stretch",
      gap: 16,
      width: "100%",
    };
  },
  field: (horizontal: boolean): ViewStyle =>
    horizontal
      ? {
          flexDirection: "row",
          alignItems: "center",
          gap: rowGap,
          width: "100%",
        }
      : {
          flexDirection: "column",
          alignItems: "stretch",
          gap: 8,
          width: "100%",
        },
  get content(): ViewStyle {
    return { flexGrow: 1, flexShrink: 1, minWidth: 0, flexDirection: "column", gap: 4 };
  },
  legend: (variant: FieldLegendVariant): TextStyle => ({
    ...fieldStateTextLabel(),
    fontSize: variant === "legend" ? controlSize.label + 1 : controlSize.label,
  }),
  get title(): TextStyle {
    return { ...fieldStateTextLabel(), alignSelf: "flex-start" };
  },
  get labelInRow(): TextStyle {
    return { ...fieldStateTextLabel(), flexShrink: 0 };
  },
  get description(): TextStyle {
    return { fontSize: density.note };
  },
  get separator(): ViewStyle {
    return {
      flexDirection: "row",
      alignItems: "center",
      gap: 8,
      minHeight: 20,
    };
  },
  get separatorLine(): ViewStyle {
    return { flexGrow: 1, height: stroke.hairline };
  },
  /** The hairline's ink, as a class (`separatorLine` keeps its layout). */
  get separatorLineClass(): string {
    return inkClass(colors.line);
  },
  get separatorText(): TextStyle {
    return { fontSize: density.note };
  },
  get error(): ViewStyle {
    return { flexDirection: "column", gap: 2 };
  },
  get errorRow(): ViewStyle {
    return { flexDirection: "row", alignItems: "flex-start", gap: 6 };
  },
  get errorText(): TextStyle {
    return { fontSize: density.note };
  },
  get errorMessage(): TextStyle {
    return { fontSize: density.note, flexShrink: 1, minWidth: 0 };
  },
};

// Private helpers & looks

/** The hairline on either side of a separator's label. */
const separatorLine = () => (
  <View style={fieldFamilyLook.separatorLine} class={fieldFamilyLook.separatorLineClass} />
);

/** The set a `FieldLegend` names, through the text it registers. */
const FieldSetContext = context<{ setLegend: (text: string | null) => void } | null>(null);

/** The gap between a label and the control beside it. */
const rowGap = 12;
