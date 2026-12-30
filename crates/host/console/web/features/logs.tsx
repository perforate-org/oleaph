// What the apps of the space logged, on every node.
import { type JSX, signal, Text, View } from "nsh";

import { Copyable, Fact, Facts, Mark, PageHeader, Panel, Small } from "@/components/console/parts";
import * as glyphs from "@/components/console/icons";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Menu, MenuContent, MenuRadioGroup, MenuRadioItem, MenuTrigger } from "@/components/ui/menu";
import { Spinner } from "@/components/ui/spinner";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { ChevronDown, ChevronRight, Icon } from "@/lib/ui/icons";
import { colors } from "@/lib/ui/theme";
import type { Call, Level } from "./api";
import { byDay, duration, factsOf, gist, type Keyed, nameOf, older, outcomeOf, type Part, partsOf, toneOf } from "./calls";
import { clock, counted } from "./spaces";
import { logs, overview, seek, sought } from "./state";

/** The calls whose lines are shown. */
const open = signal<ReadonlySet<string>>(new Set());

function turn(key: string) {
  const next = new Set(open());
  if (!next.delete(key)) {
    next.add(key);
  }
  open.set(next);
}

const TRIGGERS: { readonly [by in Call["trigger"]]: string } = {
  http: "HTTP request",
  procedure: "Procedure",
  answer: "Answer to a call",
  message: "Message",
  sql: "SQL",
  gql: "GQL",
  redis: "Redis",
  login: "Login",
  setting: "Setting",
  node: "Node",
};

/** What a choice of all is called in a menu, as no app is. */
const EVERY = "";

function AppMenu() {
  const chosen = () => {
    const { app } = sought();
    return app === null ? null : nameOf(app);
  };
  return (
    <Menu>
      <MenuTrigger variant="outline" accessibilityLabel={`App: ${chosen() ?? "all"}`} icon={glyphs.box}>
        {chosen() ?? "All logs"}
      </MenuTrigger>
      <MenuContent>
        <MenuRadioGroup value={sought().app ?? EVERY} onValueChange={(app) => seek({ app: app === EVERY ? null : app })}>
          <MenuRadioItem value={EVERY}>All logs</MenuRadioItem>
          <Each of={logs()?.apps ?? []} key={(app) => app}>
            {(app) => <MenuRadioItem value={app()}>{nameOf(app())}</MenuRadioItem>}
          </Each>
        </MenuRadioGroup>
      </MenuContent>
    </Menu>
  );
}

/** What narrows down what is listed: more than text and level if `props.children` tells more. */
export function Narrow(props: { name: string; children?: JSX.Element }) {
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <Input
        class="min-w-[200px] flex-1"
        value={sought().text}
        onValueChange={(text) => seek({ text })}
        placeholder="Search"
        accessibilityLabel={props.name}
        autoCapitalize="none"
        autoCorrect={false}
      />
      {props.children}
      <Tabs
        value={sought().level ?? "all"}
        onValueChange={(level) => seek({ level: level === "warn" || level === "error" ? level : null })}
      >
        <TabsList>
          <TabsTrigger value="all">All</TabsTrigger>
          <TabsTrigger value="warn">Warnings</TabsTrigger>
          <TabsTrigger value="error">Errors</TabsTrigger>
        </TabsList>
      </Tabs>
    </View>
  );
}

function inkOf(level: Level): string {
  return level === "error" ? "text-destructive" : level === "warn" ? "text-foreground" : "text-muted-foreground";
}

function Line(props: { part: Part }) {
  const { part } = props;
  if ("left" in part) {
    return <Text class="font-mono text-[12px] leading-[20px] text-muted-foreground">{`${counted(part.left, "line")} not kept`}</Text>;
  }
  return (
    <View class="flex-row gap-3">
      <Text class={`w-10 font-mono text-[12px] leading-[20px] ${inkOf(part.level)}`}>{part.level}</Text>
      <Text class="min-w-0 flex-1 select-text font-mono text-[12px] leading-[20px] text-foreground">{part.text}</Text>
    </View>
  );
}

function Detail(props: { call: Call }) {
  const { call } = props;
  return (
    <View class="gap-4 pt-1 pb-4 pl-7 max-md:pl-0">
      <If when={call.failed}>
        <Text class="select-text font-mono text-[12px] leading-[20px] text-destructive">{call.failed ?? ""}</Text>
      </If>
      <If when={call.printed > 0}>
        <View class="gap-0.5 rounded-lg bg-muted px-4 py-3">
          <Each of={partsOf(call)} key={({ number }) => number}>
            {(part) => <Line part={part()} />}
          </Each>
        </View>
      </If>
      <Facts>
        <Fact label="Called by" value={TRIGGERS[call.trigger]} />
        <Fact label={call.nodes.length === 1 ? "Node" : "Nodes"} value={call.nodes.join(", ")} />
        <If when={call.shard !== null}>
          <Fact label="Shard" value={call.shard ?? ""} />
        </If>
        <If when={call.version !== null}>
          <Fact label="Version" value={call.version ?? ""} />
        </If>
        <Each of={factsOf(call.effort)} key={({ label }) => label}>
          {(fact) => <Fact label={fact().label} value={fact().value} />}
        </Each>
      </Facts>
      <Copyable title="Request" code={call.request} />
    </View>
  );
}

function CallRow(props: { of: Keyed }) {
  const { key, call } = props.of;
  const shown = () => open().has(key);
  const name = `${nameOf(call.app)} ${call.asked}, ${outcomeOf(call)}, ${clock(call.at)}`;
  return (
    <View>
      <View
        role="button"
        accessibilityLabel={name}
        accessibilityState={{ expanded: shown() }}
        onPress={() => turn(key)}
        class="-mx-2 flex-row items-start gap-3 rounded-md px-2 py-2.5 hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
      >
        <View class="h-5 justify-center">
          <Icon icon={shown() ? ChevronDown : ChevronRight} size={16} tint={colors.mutedForeground} />
        </View>
        <Text class="font-mono text-[12px] leading-[20px] tabular-nums text-muted-foreground">{clock(call.at)}</Text>
        <View class="h-5 w-2.5 items-center justify-center">
          <Mark tone={toneOf(call)} />
        </View>
        <View class="min-w-0 flex-1">
          <View class="flex-row gap-2">
            <Text class="shrink truncate text-[14px] leading-[20px] font-medium text-foreground">{call.asked}</Text>
            <Small class="truncate">{nameOf(call.app)}</Small>
          </View>
          <If when={gist(call)}>
            <Text class="truncate font-mono text-[12px] leading-[20px] text-muted-foreground">{gist(call) ?? ""}</Text>
          </If>
        </View>
        <View class="flex-row gap-3 max-md:flex-col max-md:items-end max-md:gap-0">
          <Text class="text-[13px] leading-[20px] font-medium tabular-nums text-foreground">{outcomeOf(call)}</Text>
          <Small class="min-w-[52px] text-right tabular-nums">{duration(call.took)}</Small>
        </View>
      </View>
      <If when={shown()}>
        <Detail call={call} />
      </If>
    </View>
  );
}

/** What nodes did not tell. */
function Missing(props: { of: readonly string[] }) {
  return (
    <If when={props.of.length > 0}>
      <Alert icon={glyphs.warn} class="w-full rounded-lg">
        <AlertTitle>Incomplete</AlertTitle>
        <AlertDescription>
          <Each of={props.of} key={(line) => line}>
            {(line) => <Small>{line()}</Small>}
          </Each>
        </AlertDescription>
      </Alert>
    </If>
  );
}

/** What nodes told, a day at a time, as `row` shows each. `none` stands there when there is nothing. */
export function Days(props: { none: string; row: (of: Keyed) => JSX.Element }) {
  const calls = () => logs()?.calls ?? [];
  const days = () => byDay(calls(), overview()?.asOf ?? 0);
  return (
    <If when={logs()} else={<Spinner tint={colors.foreground} accessibilityLabel="Asking the nodes" />}>
      <Missing of={logs()?.missing ?? []} />
      <If when={calls().length > 0} else={<Small>{props.none}</Small>}>
        <Each of={days()} key={({ name }) => name}>
          {(day) => (
            <Panel title={day().name}>
              <View>
                <Each of={day().calls} key={({ key }) => key}>
                  {(one, at) => <View class={at() === 0 ? "" : "border-t border-border"}>{props.row(one())}</View>}
                </Each>
              </View>
            </Panel>
          )}
        </Each>
      </If>
      <If when={calls().length >= sought().last}>
        <Button variant="outline" class="self-center" onPress={() => seek(older(sought()))}>
          Older
        </Button>
      </If>
    </If>
  );
}

export function LogsPage() {
  const narrowed = () => sought().app !== null || sought().level !== null || sought().text !== "";
  return (
    <View class="gap-6 max-md:gap-4">
      <PageHeader title="Logs" />
      <Narrow name="Search the logs">
        <AppMenu />
      </Narrow>
      <Days none={narrowed() ? "No matches" : "No logs yet"} row={(of) => <CallRow of={of} />} />
    </View>
  );
}
