// A space at a glance: is it running, how busy is it here, what does it consist of, how to reach it.
import { Clipboard, computed, signal, Text, View } from "nsh";

import * as glyphs from "@/components/console/icons";
import { Chip, PageTitle, Panel, Small, Status } from "@/components/console/parts";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from "@/components/ui/item";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { toast } from "@/components/ui/toast";
import type { Shard } from "./api";
import { History } from "./history";
import { linksTo } from "./links";
import { about, counted, healthOf, healthOfAll, isRegistryStuck, rafts, type Space, sized } from "./spaces";
import { overview } from "./state";

function Header(props: { space: Space }) {
  const health = () => healthOfAll(props.space);
  const held = () => props.space.held.length;
  return (
    <View class="flex-row flex-wrap items-center gap-x-3 gap-y-2">
      <PageTitle>{props.space.name}</PageTitle>
      <Status tone={health().tone}>{health().word}</Status>
      <View class="ml-auto flex-row flex-wrap gap-2 max-md:ml-0">
        <Chip>{about(props.space)}</Chip>
        <Chip>
          {props.space.shards === null
            ? `${counted(held(), "shard")} here`
            : `${held()} of ${counted(props.space.shards, "shard")} here`}
        </Chip>
      </View>
    </View>
  );
}

/** What is wrong with `space` and what an operator can do. */
function warning(space: Space): { title: string; text: string } | null {
  const without = space.held.filter(({ replica }) => replica.assurance === "cft" && replica.leader === null);
  if (without.length > 0) {
    const which = without.map(({ id }) => id).join(", ");
    return {
      title: `${without.length === 1 ? "Shard" : "Shards"} ${which} ${without.length === 1 ? "has" : "have"} no leader`,
      text: "Reads and writes there wait. Either most of its nodes are away, or this node is cut off from them. What was written is kept, and it goes on by itself once most of them reach each other again.",
    };
  }
  if (space.held.some(({ replica }) => replica.assurance === "bft" && replica.standing === "behind")) {
    return {
      title: "This node is behind its committee",
      text: "It is fetching what the others decided. They go on without it, but have one member less to spare until it is done.",
    };
  }
  const seen = overview();
  if (seen !== null && isRegistryStuck(seen)) {
    return {
      title: "The cluster's registry has no leader",
      text: "Reads and writes go on, but no space, shard or node can be added, moved or removed until most of the registry's nodes reach each other again.",
    };
  }
  return null;
}

function Notice(props: { space: Space }) {
  const now = computed(() => warning(props.space));
  const bad = () => healthOfAll(props.space).tone === "bad";
  return (
    <If when={now()}>
      <Alert
        variant={bad() ? "destructive" : "default"}
        icon={bad() ? glyphs.stop : glyphs.warn}
        class="w-full rounded-lg"
      >
        <AlertTitle>{now()?.title ?? ""}</AlertTitle>
        <AlertDescription>
          <Text>{now()?.text ?? ""}</Text>
        </AlertDescription>
      </Alert>
    </If>
  );
}

function Figure(props: { label: string; value: string; unit: string }) {
  return (
    <Card class="min-w-0 flex-1 rounded-xl" style={{ gap: 6 }}>
      <View class="gap-1.5 px-6 max-md:px-3">
        <Text class="text-[14px] leading-[20px] text-muted-foreground max-md:text-[13px]">{props.label}</Text>
        <View class="flex-row flex-wrap items-baseline gap-x-1.5">
          <Text class="text-[30px] leading-[36px] font-semibold tracking-[-0.75px] tabular-nums text-foreground max-md:text-[22px] max-md:leading-[28px]">
            {props.value}
          </Text>
          <Small>{props.unit}</Small>
        </View>
      </View>
    </Card>
  );
}

/** How busy the node is with `space`: only a leader serves, so what others lead is not in it. */
function Figures(props: { space: Space }) {
  const here = computed(() => rafts(props.space));
  const total = (of: (raft: ReturnType<typeof here>[number]) => number) =>
    here().reduce((sum, raft) => sum + of(raft), 0);
  const stored = () => sized(total(({ bytes }) => bytes ?? 0));
  const led = () => here().filter(({ role }) => role === "leader").length;
  return (
    <If when={here().length > 0}>
      <View class="gap-2">
        <View class="flex-row gap-4 max-md:gap-2">
          <Figure label="Reads" value={total(({ load }) => load.reads).toLocaleString("en-US")} unit="/s" />
          <Figure label="Writes" value={total(({ load }) => load.writes).toLocaleString("en-US")} unit="/s" />
          <Figure label="Stored" value={stored().value} unit={stored().unit} />
        </View>
        <Small>{`On this node, which leads ${led()} of the ${counted(here().length, "shard")} it holds. Only a leader serves requests.`}</Small>
      </View>
    </If>
  );
}

/** Where the node's replica of `shard` stands, in a line. */
function standing({ replica }: Shard): string {
  if (replica.assurance === "bft") {
    return `Epoch ${replica.epoch} · height ${replica.height.toLocaleString("en-US")}`;
  }
  const behind = (replica.last ?? 0) - (replica.applied ?? 0);
  const leader = replica.role === "leader" ? "Led by this node" : `Led by node ${replica.leader}`;
  const { value, unit } = sized(replica.bytes ?? 0);
  return [
    replica.leader === null ? "Nobody leads" : leader,
    behind > 0 ? `${counted(behind, "entry").replace("entrys", "entries")} to apply` : "all applied",
    `${value} ${unit}`,
  ].join(" · ");
}

function Shards(props: { space: Space }) {
  return (
    <Panel title="Shards" note="The replicas this node holds">
      <If when={props.space.held.length > 0} else={<Small>This node holds none of this space.</Small>}>
        <ItemGroup class="gap-2">
          <Each of={props.space.held} key={(shard) => shard.id}>
            {(shard) => (
              <Item variant="outline">
                <ItemContent>
                  <View class="flex-row flex-wrap items-center gap-2">
                    <ItemTitle>{`Shard ${shard().id}`}</ItemTitle>
                    <Status tone={healthOf(shard()).tone}>{healthOf(shard()).word}</Status>
                  </View>
                  <ItemDescription>{standing(shard())}</ItemDescription>
                </ItemContent>
                <ItemActions>
                  <Small class="max-md:hidden">
                    {`Nodes ${shard()
                      .members.map(({ id }) => id)
                      .join(", ")}`}
                  </Small>
                </ItemActions>
              </Item>
            )}
          </Each>
        </ItemGroup>
      </If>
    </Panel>
  );
}

function Connect(props: { space: Space }) {
  const chosen = signal("ts");
  const links = computed(() => {
    const me = overview()?.node;
    return me === undefined ? [] : linksTo(props.space, me);
  });
  const link = () => links().find(({ id }) => id === chosen()) ?? links()[0];
  return (
    <Panel title="Connect">
      <Tabs value={link()?.id ?? "ts"} onValueChange={(id) => chosen.set(id)}>
        <TabsList>
          <Each of={links()} key={(one) => one.id}>
            {(one) => <TabsTrigger value={one().id}>{one().label}</TabsTrigger>}
          </Each>
        </TabsList>
      </Tabs>
      <View class="gap-2.5">
        <Each of={link()?.steps ?? []} key="index">
          {(step) => (
            <View class="flex-row items-center gap-3 rounded-lg bg-muted py-2.5 pr-2.5 pl-4">
              <View class="min-w-0 flex-1">
                <Text class="text-[12px] leading-[18px] text-muted-foreground">{step().title}</Text>
                <Text class="select-text font-mono text-[13px] leading-[20px] text-foreground">{step().code}</Text>
              </View>
              <Button
                variant="outline"
                size="sm"
                accessibilityLabel={`Copy ${step().title}`}
                onPress={async () => {
                  await Clipboard.writeText(step().code);
                  toast("Copied");
                }}
              >
                Copy
              </Button>
            </View>
          )}
        </Each>
      </View>
    </Panel>
  );
}

export function OverviewPage(props: { space: Space }) {
  return (
    <View class="gap-6 max-md:gap-4">
      <Header space={props.space} />
      <Notice space={props.space} />
      <Figures space={props.space} />
      <If when={rafts(props.space).length > 0}>
        <History />
      </If>
      <Shards space={props.space} />
      <Connect space={props.space} />
    </View>
  );
}
