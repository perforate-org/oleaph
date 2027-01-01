// What the graph of the space answers, as this operator was granted to see it.
import { Canvas, computed, Scroll, signal, Text, View } from "nsh";

import { Copyable, PageHeader, Panel, Refusal, Small } from "@/components/console/parts";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/ui/menu";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { colors } from "@/lib/ui/theme";
import type { Found, Question } from "./api";
import { captionOf, drawn, EACH_TIME, EMPTY, fitted, graphOf, joined, labelled, neighbours, type Node, placed, roomAlong, type Spot, type Spots, textAt, worded } from "./drawing";
import { counted } from "./spaces";
import { labels, query, session, space } from "./state";

/** What the labels of nodes are told apart by, in the order of their names. Those past the last are grey. */
const INKS = [
  "bg-[#257de0] dark:bg-[#338ced]",
  "bg-[#f47230] dark:bg-[#e76624]",
  "bg-[#00b894] dark:bg-[#00a888]",
  "bg-[#f2a600] dark:bg-[#d28e05]",
  "bg-[#ee7fac] dark:bg-[#e24d8b]",
  "bg-[#008a17] dark:bg-[#0aac23]",
  "bg-[#6a4ce2] dark:bg-[#9887ef]",
  "bg-[#ec4647] dark:bg-[#eb6263]",
];
const GREY = "bg-muted-foreground";

const inkOf = (label: string | undefined) => INKS[labels()?.nodes.indexOf(label ?? "") ?? -1] ?? GREY;

/** How wide the place of a node and its caption is, and how wide the node itself. */
const PLACE = 96;
const DOT = 16;

type Language = Question["language"];

const language = signal<Language>("gql");
const text = signal("MATCH (n)\nRETURN n\nLIMIT 25");
/** What was answered last, and of which space. */
const answered = signal<{ readonly of: string; readonly found: Found } | null>(null);
const refused = signal<string | null>(null);
const busy = signal(false);
const shown = signal<"graph" | "table">("graph");
/** The graph that is drawn: what was answered, and what it was expanded by. */
const graph = signal(EMPTY);
const spots = signal<Spots>(new Map());
const chosen = signal<number | null>(null);
/** How many neighbours of a node were asked for by each label, by both. */
const skips = new Map<string, number>();

const found = computed(() => {
  const last = answered();
  return last !== null && last.of === space()?.id ? last.found : null;
});
const visible = computed(() => drawn(graph()));

/** Asks the node, one question at a time. */
async function ask(question: Omit<Question, "space">): Promise<Found | null> {
  if (busy()) {
    return null;
  }
  busy.set(true);
  const answer = await query(question);
  busy.set(false);
  refused.set(answer.state === "refused" ? answer.why : null);
  return answer.state === "found" ? answer : null;
}

async function run() {
  const of = space()?.id;
  const answer = await ask({ language: language(), query: text() });
  if (answer === null || of === undefined) {
    return;
  }
  const next = graphOf(answer.rows);
  skips.clear();
  chosen.set(null);
  graph.set(next);
  spots.set(placed(drawn(next)));
  shown.set(next.nodes.length > 0 ? "graph" : "table");
  answered.set({ of, found: answer });
}

function show(label: string) {
  language.set("gql");
  text.set(labelled(label));
  void run();
}

/** Draws more of the neighbours of the node `id`, by edges of `label` or by any. */
async function expand(id: number, label: string | null) {
  const key = JSON.stringify([id, label]);
  const skip = skips.get(key) ?? 0;
  const answer = await ask({ language: "gql", query: neighbours(label), parameters: { id, skip } });
  if (answer === null) {
    return;
  }
  skips.set(key, skip + answer.rows.length);
  const next = joined(graph(), graphOf(answer.rows));
  graph.set(next);
  spots.set(placed(drawn(next), spots()));
}

/** What the operator is not granted anything in the space by. */
function Ungranted() {
  const who = () => {
    const now = session();
    return now.state === "in" ? now.operator : "";
  };
  const grants = () =>
    ["MATCH", "READ"]
      .flatMap((may) => ["NODES", "EDGES"].map((of) => `GRANT ${may} ON GRAPH CURRENT_GRAPH ${of} *`))
      .map((what) => `gql ${space()?.name ?? ""} ${what} TO PRINCIPAL '${who()}'`)
      .join("\n");
  return (
    <Panel title="No access" note="From the first GRANT on, everyone sees only what is granted">
      <Copyable title="In the node's console" code={grants()} />
    </Panel>
  );
}

function Asking() {
  return (
    <Panel
      title="Query"
      action={
        <Tabs value={language()} onValueChange={(next) => language.set(next === "sql" ? "sql" : "gql")}>
          <TabsList>
            <TabsTrigger value="gql">GQL</TabsTrigger>
            <TabsTrigger value="sql">SQL</TabsTrigger>
          </TabsList>
        </Tabs>
      }
    >
      <View class="gap-3">
        <Input
          multiline
          grow={12}
          class="font-mono text-[13px]"
          value={text()}
          onValueChange={(next) => text.set(next)}
          accessibilityLabel="Query"
          autoCapitalize="none"
          autoCorrect={false}
        />
        <View class="flex-row flex-wrap items-center gap-2">
          <Each of={labels()?.nodes ?? []} key={(label) => label}>
            {(label) => (
              <Button variant="outline" size="sm" accessibilityLabel={`Show ${label()}`} onPress={() => show(label())}>
                <View class="flex-row items-center gap-1.5">
                  <View class={`size-2 rounded-full ${inkOf(label())}`} />
                  <Text class="text-[13px] leading-[20px] text-foreground">{label()}</Text>
                </View>
              </Button>
            )}
          </Each>
          <View class="ml-auto">
            <Button disabled={busy()} onPress={run}>
              Run
            </Button>
          </View>
        </View>
      </View>
    </Panel>
  );
}

const size = signal({ width: 0, height: 0 });
const fit = computed(() => fitted(spots(), size(), PLACE / 2));

/** The edges, under the nodes: a line from one to the other, with an arrow at its end. */
function Edges() {
  return (
    <Canvas
      class="absolute inset-0"
      accessibilityElementsHidden
      draw={(cx) => {
        const { nodes, edges } = visible();
        const at = fit();
        cx.strokeStyle = colors.mutedForeground;
        cx.fillStyle = colors.mutedForeground;
        cx.font = '11px "Geist Sans", Geist, system-ui, sans-serif';
        cx.textAlign = "center";
        const line = () => {
          cx.globalAlpha = 0.5;
          cx.stroke();
          cx.globalAlpha = 1;
        };
        // Where the captions of the nodes are, and then the names of the edges too.
        const taken = nodes.flatMap((node) => {
          const spot = at.get(node.id);
          const wide = Math.min(cx.measureText(captionOf(node)).width, PLACE);
          return spot === undefined ? [] : [spot, ...textAt({ x: spot.x, y: spot.y + DOT }, wide)];
        });
        for (const { from, to, label } of edges) {
          const [a, b] = [at.get(from), at.get(to)];
          if (a === undefined || b === undefined) {
            continue;
          }
          const far = Math.hypot(b.x - a.x, b.y - a.y);
          cx.beginPath();
          if (far < 1) {
            // To itself.
            cx.arc(a.x, a.y - DOT, DOT / 2, 0, 2 * Math.PI);
            line();
            continue;
          }
          const [x, y] = [(b.x - a.x) / far, (b.y - a.y) / far];
          const tip: Spot = { x: b.x - x * (DOT / 2 + 2), y: b.y - y * (DOT / 2 + 2) };
          cx.moveTo(a.x, a.y);
          cx.lineTo(tip.x, tip.y);
          line();
          cx.beginPath();
          cx.moveTo(tip.x, tip.y);
          cx.lineTo(tip.x - 7 * x + 3.5 * y, tip.y - 7 * y - 3.5 * x);
          cx.lineTo(tip.x - 7 * x - 3.5 * y, tip.y - 7 * y + 3.5 * x);
          cx.fill();
          // The name stands on the line, where there is room for it.
          const turn = Math.atan2(y, x);
          const upright = Math.abs(turn) > Math.PI / 2 ? turn + Math.PI : turn;
          const up: Spot = { x: 8 * Math.sin(upright), y: -8 * Math.cos(upright) };
          const raised = (end: Spot): Spot => ({ x: end.x + up.x, y: end.y + up.y });
          const middle = roomAlong([raised(a), raised(b)], cx.measureText(label).width, taken);
          if (middle !== undefined) {
            cx.save();
            cx.translate(middle.x, middle.y);
            cx.rotate(upright);
            cx.fillText(label, 0, 4);
            cx.restore();
          }
        }
      }}
    />
  );
}

function Dot(props: { node: Node }) {
  const spot = () => fit().get(props.node.id) ?? { x: 0, y: 0 };
  const is = () => chosen() === props.node.id;
  return (
    <View
      role="button"
      accessibilityLabel={`${props.node.labels.join(", ") || "Node"} ${captionOf(props.node)}`}
      accessibilityState={{ selected: is() }}
      onPress={() => chosen.set(is() ? null : props.node.id)}
      class="absolute items-center gap-0.5 rounded-md focus-visible:outline-2 focus-visible:outline-ring"
      style={{ width: PLACE, left: spot().x - PLACE / 2, top: spot().y - DOT / 2 }}
    >
      <View class={`size-4 rounded-full border-2 ${is() ? "border-foreground" : "border-background"} ${inkOf(props.node.labels[0])}`} />
      <Text class="max-w-full truncate text-[11px] leading-[14px] text-foreground">{captionOf(props.node)}</Text>
    </View>
  );
}

/** What the node that is chosen has, and the way on from it. */
function Chosen(props: { node: Node }) {
  return (
    <View role="group" accessibilityLabel={captionOf(props.node)} class="w-72 gap-4 border-l border-border pl-5 max-md:w-full max-md:border-l-0 max-md:pl-0">
      <View class="gap-1">
        <Text class="text-[16px] leading-[24px] font-semibold text-foreground">{captionOf(props.node)}</Text>
        <Small>{props.node.labels.join(", ") || "No label"}</Small>
      </View>
      <Scroll class="max-h-[340px]">
        <View class="gap-2.5">
          <Each of={Object.entries(props.node.properties)} key={([name]) => name}>
            {(property) => (
              <View>
                <Text class="text-[12px] leading-[16px] text-muted-foreground">{property()[0]}</Text>
                <Text class="select-text text-[13px] leading-[20px] text-foreground">{worded(property()[1])}</Text>
              </View>
            )}
          </Each>
        </View>
      </Scroll>
      <Menu>
        <MenuTrigger variant="outline" accessibilityLabel="Expand">
          {`Expand by ${EACH_TIME}`}
        </MenuTrigger>
        <MenuContent>
          <MenuItem onSelect={() => expand(props.node.id, null)}>All edges</MenuItem>
          <Each of={labels()?.edges ?? []} key={(label) => label}>
            {(label) => <MenuItem onSelect={() => expand(props.node.id, label())}>{label()}</MenuItem>}
          </Each>
        </MenuContent>
      </Menu>
    </View>
  );
}

function Drawing() {
  const one = () => graph().nodes.find(({ id }) => id === chosen()) ?? null;
  return (
    <View class="flex-row gap-5 max-md:flex-col">
      <View
        class="h-[520px] min-w-0 flex-1 overflow-hidden rounded-lg border border-border max-md:h-[380px] max-md:flex-none"
        onLayout={(event) => {
          const { width, height } = event.bounds.size;
          size.set({ width, height });
        }}
      >
        <Edges />
        <Each of={visible().nodes} key={({ id }) => id}>
          {(node) => <Dot node={node()} />}
        </Each>
      </View>
      <If when={one()}>{(node) => <Chosen node={node()} />}</If>
    </View>
  );
}

function Table(props: { found: Found }) {
  const CELL = "w-48 px-3 py-2";
  return (
    <Scroll horizontal class="rounded-lg border border-border">
      <Scroll class="max-h-[520px]">
        <View role="table" accessibilityLabel="Rows">
          <View role="row" class="flex-row border-b border-border bg-muted">
            <Each of={props.found.columns} key="index">
              {(name) => <Text class={`${CELL} truncate text-[12px] leading-[20px] font-medium text-muted-foreground`}>{name()}</Text>}
            </Each>
          </View>
          <Each of={props.found.rows} key="index">
            {(row) => (
              <View role="row" class="flex-row border-b border-border">
                <Each of={row()} key="index">
                  {(value) => <Text class={`${CELL} max-h-24 select-text font-mono text-[12px] leading-[20px] text-foreground`}>{worded(value())}</Text>}
                </Each>
              </View>
            )}
          </Each>
        </View>
      </Scroll>
    </Scroll>
  );
}

function Answered(props: { found: Found }) {
  const note = () => {
    const { rows, rest } = props.found;
    const { nodes } = graph();
    const left = nodes.length - visible().nodes.length;
    const parts = [
      rest === "some" ? `First ${counted(rows.length, "row")}` : counted(rows.length, "row"),
      ...(nodes.length > 0 ? [counted(nodes.length, "node")] : []),
      ...(left > 0 ? [`${left} not drawn`] : []),
    ];
    return parts.join(" · ");
  };
  return (
    <Panel
      title="Answer"
      note={note()}
      action={
        <If when={graph().nodes.length > 0}>
          <Tabs value={shown()} onValueChange={(next) => shown.set(next === "table" ? "table" : "graph")}>
            <TabsList>
              <TabsTrigger value="graph">Graph</TabsTrigger>
              <TabsTrigger value="table">Table</TabsTrigger>
            </TabsList>
          </Tabs>
        </If>
      }
    >
      <If when={shown() === "graph" && graph().nodes.length > 0} else={<Table found={props.found} />}>
        <Drawing />
      </If>
    </Panel>
  );
}

export function GraphPage() {
  const isBare = () => labels()?.sees === "nothing";
  return (
    <View class="gap-6">
      <PageHeader title="Graph" />
      <If when={!isBare()} else={<Ungranted />}>
        <Asking />
        <If when={refused()}>{(why) => <Refusal title="Not answered" why={why()} />}</If>
        <If when={found()}>{(seen) => <Answered found={seen()} />}</If>
      </If>
    </View>
  );
}
