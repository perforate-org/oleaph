// The pages of the cluster: its nodes, and its shards.
import { computed, View } from "nsh";

import { Bar, Chip, Copyable, Entry, EntryCard, Fact, PageHeader, Panel } from "@/components/console/parts";
import { Warning } from "@/components/console/warning";
import type { Overview } from "./api";
import { answers, lagOf, lasting, type Node, nodesOf, registryTrouble, troubleOf } from "./nodes";
import { bySpace, bytesOf, health, leaderOf, type Placed, registryOf, served, spanned } from "./shards";
import { clock, counted, isRegistry, size, type Tone } from "./spaces";
import { spaces } from "./state";

/** Says that nobody told of it. */
const UNKNOWN = "Not known";

/** The shards that `node` holds and leads. */
function Holds(props: { node: Node }) {
  const shards = () => props.node.fare?.shards;
  const led = () =>
    shards()?.filter(({ replica }) => replica.assurance === "cft" && replica.role === "leader").length ?? 0;
  const held = () => shards()?.length;
  return <Fact label="Shards" value={held() === undefined ? UNKNOWN : `Holds ${held()}`} note={held() === undefined ? undefined : `leads ${led()}`} />;
}

function Lag(props: { seen: Overview; node: Node }) {
  const lag = () => (props.node.standing === "silent" ? null : lagOf(props.seen, props.node.id));
  const value = () => {
    const entries = lag();
    if (entries === null) {
      return UNKNOWN;
    }
    return entries === 0 ? "None" : `${entries.toLocaleString("en-US")} ${entries === 1 ? "entry" : "entries"}`;
  };
  return <Fact label="Lag" value={value()} />;
}

function Disk(props: { node: Node }) {
  const room = () => props.node.fare?.room ?? null;
  const used = () => {
    const disk = room();
    return disk === null ? 0 : 1 - disk.free / disk.total;
  };
  const tone = (): Tone => (used() >= 0.95 ? "bad" : used() >= 0.85 ? "warn" : "ok");
  return (
    <If when={room()} else={<Fact label="Disk" value={UNKNOWN} />}>
      {(disk) => (
        <Fact label="Disk" value={`${Math.round(used() * 100)}% used`} note={`${size(disk().free)} free`}>
          <Bar part={used()} tone={tone()} />
        </Fact>
      )}
    </If>
  );
}

function NodeEntry(props: { seen: Overview; node: Node }) {
  const { node } = props;
  const note = () => {
    if (props.node.here) {
      return "This node";
    }
    if (props.node.standing === "silent") {
      return props.node.asOf === null ? "Never responded" : `As of ${clock(props.node.asOf)}`;
    }
    return props.node.standing === "answering" && props.node.fare === null ? "Another cluster" : undefined;
  };
  const started = () => props.node.fare?.started;
  return (
    <EntryCard name={`Node ${node.id}`} tone={answers(props.node).tone} word={answers(props.node).word} note={note()}>
      <Holds node={props.node} />
      <Lag seen={props.seen} node={props.node} />
      <Disk node={props.node} />
      <Fact
        label="Running for"
        value={started() === undefined || props.node.standing === "silent" ? UNKNOWN : lasting(props.seen.asOf - (started() ?? 0))}
        note={props.node.fare === null ? (props.node.addr ?? undefined) : `Version ${props.node.fare.version} · ${props.node.addr}`}
      />
    </EntryCard>
  );
}

export function NodesPage(props: { seen: Overview }) {
  const nodes = computed(() => nodesOf(props.seen));
  const answering = () => nodes().filter(({ standing }) => standing === "answering").length;
  return (
    <View class="gap-6 max-md:gap-4">
      <PageHeader title="Nodes">
        <Chip>{`${answering()} of ${nodes().length} responding`}</Chip>
      </PageHeader>
      <Warning of={troubleOf(props.seen, props.seen.shards)} />
      <View class="gap-3">
        <Each of={nodes()} key={({ id }) => id}>
          {(node) => <NodeEntry seen={props.seen} node={node()} />}
        </Each>
      </View>
      <Copyable title="Terminal" code="status" />
    </View>
  );
}

/** What a second brings to a shard, if its leader said. */
function each(count: number | undefined): string {
  return count === undefined ? UNKNOWN : `${count.toLocaleString("en-US")} /s`;
}

/** What is known of a shard that elects a leader: how busy and how large it is. */
function Served(props: { placed: Placed }) {
  const stored = () => bytesOf(props.placed);
  return (
    <>
      <Fact label="Reads" value={each(served(props.placed)?.reads)} />
      <Fact label="Writes" value={each(served(props.placed)?.writes)} />
      <Fact label="Size" value={stored() === null ? UNKNOWN : size(stored() ?? 0)} />
    </>
  );
}

function ShardEntry(props: { placed: Placed }) {
  const { placed } = props;
  const committee = () => {
    const replica = props.placed.told?.shard.replica;
    return replica?.assurance === "bft" ? replica : null;
  };
  return (
    <Entry
      name={`Shard ${placed.id}`}
      tone={health(props.placed).tone}
      word={health(props.placed).word}
      note={props.placed.keys === null || isRegistry(placed.id) ? undefined : `Keys: ${spanned(props.placed.keys)}`}
    >
      <Fact label="Leader" value={leaderOf(props.placed)} note={`on nodes ${props.placed.nodes.join(", ")}`} />
      <If when={committee()} else={<Served placed={props.placed} />}>
        {(replica) => (
          <>
            <Fact label="Height" value={replica().height.toLocaleString("en-US")} />
            <Fact label="Epoch" value={String(replica().epoch)} />
          </>
        )}
      </If>
    </Entry>
  );
}

/** How `shards` share what the space stores: each as wide as its part. */
function Shares(props: { shards: readonly Placed[] }) {
  const sizes = () => props.shards.map((placed) => bytesOf(placed) ?? 0);
  const total = () => sizes().reduce((sum, one) => sum + one, 0);
  return (
    <If when={props.shards.length > 1 && total() > 0}>
      <View class="h-2 flex-row gap-0.5 overflow-hidden rounded-full" accessibilityElementsHidden>
        <Each of={sizes()} key="index">
          {(bytes) => <View class="h-full min-w-1 bg-primary" style={{ flexGrow: bytes() / total(), flexBasis: 0 }} />}
        </Each>
      </View>
    </If>
  );
}

export function ShardsPage(props: { seen: Overview }) {
  const groups = computed(() => {
    const shards = bySpace(props.seen);
    return spaces().flatMap(({ id, name }) => {
      const of = shards.get(id);
      return of === undefined ? [] : [{ id, name, shards: of }];
    });
  });
  const total = () => groups().reduce((sum, { shards }) => sum + shards.length, 0);
  return (
    <View class="gap-6 max-md:gap-4">
      <PageHeader title="Shards">
        <Chip>{counted(total(), "shard")}</Chip>
      </PageHeader>
      <Warning of={registryTrouble(props.seen)} />
      <Each of={groups()} key={({ id }) => id}>
        {(group) => (
          <Panel title={group().name} note={counted(group().shards.length, "shard")}>
            <View class="gap-6">
              <Shares shards={group().shards} />
              <Each of={group().shards} key={({ id }) => id}>
                {(placed, at) => (
                  <View class={at() === 0 ? "" : "border-t border-border pt-6"}>
                    <ShardEntry placed={placed()} />
                  </View>
                )}
              </Each>
            </View>
          </Panel>
        )}
      </Each>
      <If when={registryOf(props.seen)}>
        {(registry) => (
          <Panel title="Registry">
            <ShardEntry placed={registry()} />
          </Panel>
        )}
      </If>
      <Copyable title="Terminal" code="shards" />
    </View>
  );
}
