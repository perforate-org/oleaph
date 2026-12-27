// What the node served of the space over the last hour or day.
import { computed, signal, Text, View } from "nsh";

import { Panel, Small } from "@/components/console/parts";
import { Grid, Line, Plot } from "@/components/ui/plot";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { sized } from "./spaces";
import { overview, track } from "./state";
import { ceiling, clock, points, RANGES, runs } from "./track";

type What = "reads" | "writes" | "bytes";

const range = signal<keyof typeof RANGES>("hour");
/** The moment under the pointer, in whichever chart it is over. */
const pointed = signal<number | null>(null);

const until = () => overview()?.asOf ?? 0;

function worded(what: What, value: number): string {
  if (what !== "bytes") {
    return `${Math.round(value).toLocaleString("en-US")} /s`;
  }
  const { value: size, unit } = sized(value);
  return `${size} ${unit}`;
}

function Chart(props: { label: string; what: What }) {
  const rows = computed(() => {
    const seen = track();
    return seen === null ? [] : points(seen, props.what, RANGES[range()], until());
  });
  const cut = computed(() => runs(rows(), RANGES[range()].step));
  const most = () => rows().reduce((top, { value }) => Math.max(top, value), 0);
  const top = () => ceiling(most());
  const said = () => {
    const row = rows().find(({ at }) => at === pointed());
    return row === undefined ? `peak ${worded(props.what, most())}` : worded(props.what, row.value);
  };
  return (
    <View class="flex-row items-center gap-3.5">
      <View class="w-[116px] max-md:w-[92px]">
        <Text class="text-[14px] leading-[20px] font-medium text-foreground">{props.label}</Text>
        <Small class="tabular-nums">{said()}</Small>
      </View>
      <Plot
        data={rows()}
        x="at"
        y="value"
        xScale={{ type: "linear", domain: [until() - RANGES[range()].span, until()] }}
        yScale={{ type: "linear", domain: [0, top()] }}
        accessibilityLabel={`${props.label} over the last ${range()}, peak ${worded(props.what, most())}`}
        accessibilityValue={{ text: said() }}
        dotClass="size-2 rounded-full bg-foreground"
        onHoverChange={({ index }) => pointed.set(index === null ? null : (rows()[index]?.at ?? null))}
        class="h-[74px] min-w-0 flex-1"
      >
        <Grid y={[0, top() / 2, top()]} class="stroke-border" />
        <Each of={cut()} key="index">
          {(run) => (
            <Line
              data={run()}
              x="at"
              y="value"
              curve="linear"
              dot={run().length === 1}
              dotClass="size-1 rounded-full bg-foreground"
              hoverDotClass="hidden"
              class="stroke-[1.5px] stroke-foreground"
            />
          )}
        </Each>
      </Plot>
    </View>
  );
}

/** The times under the charts, and the one under the pointer beside them. */
function Times() {
  const { hour, day } = RANGES;
  const marks = () => {
    const { span } = range() === "hour" ? hour : day;
    return [1, 2 / 3, 1 / 3, 0].map((part) => clock(until() - span * part));
  };
  return (
    <View class="flex-row items-center gap-3.5">
      <View class="w-[116px] max-md:w-[92px]">
        <Small class="tabular-nums">{pointed() === null ? "" : `at ${clock(pointed() ?? 0)}`}</Small>
      </View>
      <View class="min-w-0 flex-1 flex-row justify-between">
        <Each of={marks()} key="index">
          {(at) => <Text class="text-[12px] leading-[16px] tabular-nums text-muted-foreground">{at()}</Text>}
        </Each>
      </View>
    </View>
  );
}

export function History() {
  const recorded = () => (track()?.at.length ?? 0) > 0;
  return (
    <Panel
      title="Activity"
      note="What this node served as a leader"
      action={
        <Tabs value={range()} onValueChange={(next) => range.set(next === "day" ? "day" : "hour")}>
          <TabsList>
            <TabsTrigger value="hour">1 hour</TabsTrigger>
            <TabsTrigger value="day">24 hours</TabsTrigger>
          </TabsList>
        </Tabs>
      }
    >
      <If when={recorded()} else={<Small>Nothing yet. The node records a point each minute while it leads a shard of this space.</Small>}>
        <View class="gap-5">
          <Chart label="Reads" what="reads" />
          <Chart label="Writes" what="writes" />
          <Chart label="Stored" what="bytes" />
          <Times />
        </View>
      </If>
    </Panel>
  );
}
