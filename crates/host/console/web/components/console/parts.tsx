// The console's own small parts, each drawn with shadcn-nsh's.
import { Clipboard, type JSX, Text, View } from "nsh";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { toast } from "@/components/ui/toast";
import type { Tone } from "@/features/spaces";

export function Small(props: { children: string; class?: string }) {
  return <Text class={`text-[13px] leading-[20px] text-muted-foreground ${props.class ?? ""}`}>{props.children}</Text>;
}

export function PageTitle(props: { children: string }) {
  return (
    <Text role="header" accessibilityLevel={1} class="text-[24px] leading-[32px] font-semibold tracking-[-0.6px] text-foreground">
      {props.children}
    </Text>
  );
}

/** A card with a title, and what stands beside it. */
export function Panel(props: { title: string; note?: string; action?: JSX.Element; children: JSX.Element; class?: string }) {
  return (
    <Card class={`w-full rounded-xl ${props.class ?? ""}`}>
      <CardHeader>
        <CardTitle>{props.title}</CardTitle>
        <If when={props.note}>
          <CardDescription>{props.note ?? ""}</CardDescription>
        </If>
        <If when={props.action}>
          <CardAction>{props.action}</CardAction>
        </If>
      </CardHeader>
      <CardContent>{props.children}</CardContent>
    </Card>
  );
}

export function Chip(props: { children: string }) {
  return <Badge class="border border-border bg-transparent text-foreground">{props.children}</Badge>;
}

/** Each state has its own shape as well as its colour, so it reads without colour too. */
export function Mark(props: { tone: Tone }) {
  return (
    <View
      class={
        props.tone === "ok"
          ? "size-2 rounded-full bg-success"
          : props.tone === "warn"
            ? "size-2 rounded-[1px] bg-warning rotate-45"
            : props.tone === "bad"
              ? "h-[3px] w-2.5 bg-destructive"
              : "size-2 rounded-full border border-muted-foreground"
      }
    />
  );
}

export function Status(props: { tone: Tone; children: string }) {
  return (
    <View class="h-[22px] flex-row items-center gap-1.5 rounded-full border border-border px-2">
      <Mark tone={props.tone} />
      <Text class="text-[12px] leading-[16px] font-medium text-foreground">{props.children}</Text>
    </View>
  );
}

/** Code to take along, with what it is for. */
export function Copyable(props: { title: string; code: string }) {
  return (
    <View class="flex-row items-center gap-3 rounded-lg bg-muted py-2.5 pr-2.5 pl-4">
      <View class="min-w-0 flex-1">
        <Text class="text-[12px] leading-[18px] text-muted-foreground">{props.title}</Text>
        <Text class="select-text font-mono text-[13px] leading-[20px] text-foreground">{props.code}</Text>
      </View>
      <Button
        variant="outline"
        size="sm"
        accessibilityLabel={`Copy ${props.title}`}
        onPress={async () => {
          await Clipboard.writeText(props.code);
          toast("Copied");
        }}
      >
        Copy
      </Button>
    </View>
  );
}

/** What the page is, with its state beside it and its figures at the end. */
export function PageHeader(props: { title: string; state?: JSX.Element; children?: JSX.Element }) {
  return (
    <View class="flex-row flex-wrap items-center gap-x-3 gap-y-2">
      <PageTitle>{props.title}</PageTitle>
      {props.state}
      <View class="ml-auto flex-row flex-wrap gap-2 max-md:ml-0">{props.children}</View>
    </View>
  );
}

/** A part of a page that tells of one thing, which its title names. */
export function Section(props: { title: string; figures: JSX.Element; children: JSX.Element }) {
  return (
    <View role="group" accessibilityLabel={props.title} class="gap-4">
      <View class="flex-row flex-wrap items-center gap-2">
        <Text role="header" accessibilityLevel={2} class="text-[18px] leading-[28px] font-semibold text-foreground">
          {props.title}
        </Text>
        <View class="ml-auto flex-row flex-wrap gap-2">{props.figures}</View>
      </View>
      {props.children}
    </View>
  );
}

interface EntryProps {
  readonly name: string;
  readonly tone: Tone;
  readonly word: string;
  readonly note?: string;
  /** Its facts, side by side. */
  readonly children: JSX.Element;
}

/** One thing among its likes, such as a shard in the panel of its space: its name, how it is, and its facts. */
export function Entry(props: EntryProps) {
  return (
    <View role="group" accessibilityLabel={props.name} class="gap-4">
      <View class="flex-row flex-wrap items-center gap-x-2.5 gap-y-1">
        <Text class="text-[16px] leading-[24px] font-semibold text-foreground">{props.name}</Text>
        <Status tone={props.tone}>{props.word}</Status>
        <If when={props.note}>
          <Small class="ml-auto max-md:ml-0 max-md:w-full">{props.note ?? ""}</Small>
        </If>
      </View>
      <Facts>{props.children}</Facts>
    </View>
  );
}

/** An {@link Entry} on a card of its own. */
export function EntryCard(props: EntryProps) {
  return (
    <Card class="w-full rounded-xl">
      <View class="px-6 max-md:px-4">
        <Entry {...props} />
      </View>
    </Card>
  );
}

export function Facts(props: { children: JSX.Element }) {
  return <View class="grid grid-cols-4 gap-x-6 gap-y-4 max-md:grid-cols-2 max-md:gap-x-4">{props.children}</View>;
}

/** A fact of an {@link Entry}. */
export function Fact(props: { label: string; value: string; note?: string; children?: JSX.Element }) {
  return (
    <View class="min-w-0 gap-0.5">
      <Text class="text-[12px] leading-[16px] text-muted-foreground">{props.label}</Text>
      <Text class="text-[14px] leading-[20px] font-medium tabular-nums text-foreground">{props.value}</Text>
      {props.children}
      <If when={props.note}>
        <Text class="text-[12px] leading-[16px] text-muted-foreground">{props.note ?? ""}</Text>
      </If>
    </View>
  );
}

/** How much of a whole `part` is, from 0 to 1. What it says stands beside it. */
export function Bar(props: { part: number; tone?: Tone }) {
  return (
    <View class="my-1 h-1.5 w-full overflow-hidden rounded-full bg-muted" accessibilityElementsHidden>
      <View
        class={`h-full rounded-full ${props.tone === "bad" ? "bg-destructive" : props.tone === "warn" ? "bg-warning" : "bg-primary"}`}
        style={{ width: `${Math.round(Math.min(Math.max(props.part, 0), 1) * 100)}%` }}
      />
    </View>
  );
}
