// The nodes that decide a BFT space together, and how well each does its part.
import { computed, View } from "nsh";

import { Bar, Chip, Copyable, EntryCard, Fact, Facts, PageHeader, Panel } from "@/components/console/parts";
import { Warning } from "@/components/console/warning";
import type { Bft, Member, Overview, Shard } from "./api";
import { answers, lasting, nodesOf, troubleOf } from "./nodes";
import { bySpace } from "./shards";
import { healthOf, type Space, type Tone } from "./spaces";

/** Below this part of the votes of the most active member, one is told of as slow. */
const SLOW = 0.5;

/** The part of the most active member's votes that `seat` gave. */
export function share(seat: Member, members: readonly Member[]): number {
  const most = Math.max(...members.map(({ given }) => given ?? 0));
  return most === 0 ? 1 : (seat.given ?? 0) / most;
}

function Seat(props: { seen: Overview; shard: Shard; member: Member }) {
  const node = () => nodesOf(props.seen).find(({ id }) => id === props.member.id);
  const part = () => share(props.member, props.shard.members);
  const answer = () => answers({ standing: node()?.standing ?? "unasked" });
  const slow = (): Tone => (part() < SLOW ? "warn" : "ok");
  return (
    <EntryCard
      name={`Node ${props.member.id}`}
      tone={answer().tone}
      word={answer().word}
      note={props.member.id === props.seen.node.id ? "This node" : props.member.addr}
    >
      <View class="col-span-full">
        <Fact
          label="Votes in this epoch"
          value={(props.member.given ?? 0).toLocaleString("en-US")}
          note={`${Math.round(part() * 100)}% of the top`}
        >
          <Bar part={part()} tone={slow()} />
        </Fact>
      </View>
    </EntryCard>
  );
}

function Seats(props: { seen: Overview; shard: Shard; replica: Bft }) {
  const since = () => props.replica.since;
  return (
    <View class="gap-3">
      <Panel title={`Shard ${props.shard.id}`} note={healthOf(props.shard).word}>
        <Facts>
          <Fact label="Members" value={String(props.shard.members.length)} />
          <Fact label="Can lose" value={String(props.replica.tolerates)} />
          <Fact label="Height" value={props.replica.height.toLocaleString("en-US")} />
          <Fact
            label="Epoch"
            value={String(props.replica.epoch)}
            note={since() === null ? undefined : `began ${lasting(props.seen.asOf - (since() ?? 0))} ago`}
          />
        </Facts>
      </Panel>
      <View class="grid grid-cols-2 gap-3 max-md:grid-cols-1">
        <Each of={props.shard.members} key={({ id }) => id}>
          {(member) => <Seat seen={props.seen} shard={props.shard} member={member()} />}
        </Each>
      </View>
    </View>
  );
}

/** Of a committee that the node is no member of. */
function Elsewhere(props: { seen: Overview; space: Space }) {
  const members = () => new Set(bySpace(props.seen).get(props.space.id)?.flatMap(({ nodes }) => nodes));
  return (
    <Panel title={`Node ${props.seen.node.id}`} note="Not a member">
      <Fact label="Members" value={[...members()].map((id) => `Node ${id}`).join(", ") || "Not known"} />
    </Panel>
  );
}

export function CommitteePage(props: { seen: Overview; space: Space }) {
  const committees = computed(() =>
    props.space.held.flatMap((shard) => (shard.replica.assurance === "bft" ? [{ shard, replica: shard.replica }] : [])),
  );
  return (
    <View class="gap-6 max-md:gap-4">
      <PageHeader title="Committee">
        <Chip>{props.space.name}</Chip>
      </PageHeader>
      <Warning of={troubleOf(props.seen, props.space.held)} />
      <If when={committees().length > 0} else={<Elsewhere seen={props.seen} space={props.space} />}>
        <Each of={committees()} key={({ shard }) => shard.id}>
          {(one) => <Seats seen={props.seen} shard={one().shard} replica={one().replica} />}
        </Each>
      </If>
      <Copyable title="Terminal" code="committees" />
    </View>
  );
}
