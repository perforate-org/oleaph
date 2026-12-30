// What happened to the nodes themselves.
import { Text, View } from "nsh";

import { Mark, PageHeader, Small } from "@/components/console/parts";
import type { Call } from "./api";
import { toneOf } from "./calls";
import { Days, Narrow } from "./logs";
import { clock } from "./spaces";
import { sought } from "./state";

function EventRow(props: { of: Call }) {
  const { at, asked, nodes } = props.of;
  return (
    <View class="flex-row items-start gap-3 py-2.5">
      <Text class="font-mono text-[12px] leading-[20px] tabular-nums text-muted-foreground">{clock(at)}</Text>
      <View class="h-5 w-2.5 items-center justify-center">
        <Mark tone={toneOf(props.of)} />
      </View>
      <Text class="min-w-0 flex-1 select-text text-[14px] leading-[20px] text-foreground">{asked}</Text>
      <Small class="tabular-nums">{nodes.map((node) => `n${node}`).join(", ")}</Small>
    </View>
  );
}

export function EventsPage() {
  const narrowed = () => sought().level !== null || sought().text !== "";
  return (
    <View class="gap-6 max-md:gap-4">
      <PageHeader title="Events" />
      <Narrow name="Search the events" />
      <Days none={narrowed() ? "No matches" : "No events yet"} row={({ call }) => <EventRow of={call} />} />
    </View>
  );
}
