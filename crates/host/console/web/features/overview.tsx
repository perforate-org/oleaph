// A space at a glance: is it running, how busy is it here, what does it consist of, how to reach it.
import { computed, signal, Text, View } from "nsh";

import { Chip, Copyable, PageHeader, Panel, Section, Small, Status } from "@/components/console/parts";
import { Warning } from "@/components/console/warning";
import { Card } from "@/components/ui/card";
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from "@/components/ui/item";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import type { Shard } from "./api";
import { History } from "./history";
import { linksTo } from "./links";
import { registryTrouble, serving, type Trouble, troubleOf, waiting } from "./nodes";
import { about, counted, healthOf, healthOfAll, rafts, type Space, size, sized } from "./spaces";
import { overview } from "./state";

function Header(props: { space: Space }) {
  const health = () => healthOfAll(props.space);
  return (
    <PageHeader title={props.space.name} state={<Status tone={health().tone}>{health().word}</Status>}>
      <Chip>{about(props.space)}</Chip>
      <If when={props.space.shards !== null}>
        <Chip>{counted(props.space.shards ?? 0, "shard")}</Chip>
      </If>
    </PageHeader>
  );
}

/** What is wrong with `space` and what follows from it. */
function warning(space: Space): Trouble | null {
  const seen = overview();
  if (seen === null) {
    return null;
  }
  const trouble = troubleOf(seen, space.held);
  if (trouble !== null) {
    return trouble;
  }
  const without = space.held.filter(({ replica }) => replica.assurance === "cft" && replica.leader === null);
  if (without.length > 0) {
    const which = without.map(({ id }) => id).join(", ");
    return {
      tone: "bad",
      title: `${without.length === 1 ? "Shard" : "Shards"} ${which} ${without.length === 1 ? "has" : "have"} no leader`,
      facts: waiting(
        without.length === space.held.length ? "Waiting" : `Waiting on ${counted(without.length, "shard")}`,
        without.flatMap(({ members }) => members.map(({ id }) => id)),
      ),
    };
  }
  if (space.held.some(({ replica }) => replica.assurance === "bft" && replica.standing === "behind")) {
    return { tone: "warn", title: `Node ${seen.node.id} is behind its committee`, facts: [serving("Running")] };
  }
  return registryTrouble(seen);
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
  return (
    <If when={here().length > 0}>
        <View class="flex-row gap-4 max-md:gap-2">
          <Figure label="Reads" value={total(({ load }) => load.reads).toLocaleString("en-US")} unit="/s" />
          <Figure label="Writes" value={total(({ load }) => load.writes).toLocaleString("en-US")} unit="/s" />
          <Figure label="Stored" value={stored().value} unit={stored().unit} />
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
  return [
    replica.leader === null ? "Nobody leads" : leader,
    behind > 0 ? `${counted(behind, "entry").replace("entrys", "entries")} to apply` : "all applied",
    size(replica.bytes ?? 0),
  ].join(" · ");
}

function Shards(props: { space: Space }) {
  return (
    <Panel title="Shards">
      <If when={props.space.held.length > 0} else={<Small>None</Small>}>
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
          {(step) => <Copyable title={step().title} code={step().code} />}
        </Each>
      </View>
    </Panel>
  );
}

/** What the node that tells has of `space`. */
function Here(props: { space: Space }) {
  const replicas = () => rafts(props.space);
  const held = () => props.space.held.length;
  return (
    <Section
      title={`Node ${overview()?.node.id ?? ""}`}
      figures={
        <>
          <Chip>
            {props.space.shards === null
              ? `Holds ${counted(held(), "shard")}`
              : `Holds ${held()} of ${counted(props.space.shards, "shard")}`}
          </Chip>
          <If when={replicas().length > 0}>
            <Chip>{`Leads ${replicas().filter(({ role }) => role === "leader").length}`}</Chip>
          </If>
        </>
      }
    >
      <Figures space={props.space} />
      <If when={replicas().length > 0}>
        <History />
      </If>
      <Shards space={props.space} />
    </Section>
  );
}

export function OverviewPage(props: { space: Space }) {
  return (
    <View class="gap-6 max-md:gap-4">
      <Header space={props.space} />
      <Warning of={warning(props.space)} />
      <Here space={props.space} />
      <Connect space={props.space} />
    </View>
  );
}
