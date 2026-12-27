// The console's own small parts, each drawn with shadcn-nsh's.
import { type JSX, Text, View } from "nsh";

import { Badge } from "@/components/ui/badge";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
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
