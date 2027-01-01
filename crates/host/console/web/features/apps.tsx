// The apps of a space, and one of them: its versions, what may put more, and what was done to it.
import { computed, type JSX, signal, Text, View } from "nsh";

import { Chip, Fact, Facts, Out, PageHeader, Panel, Small, Status } from "@/components/console/parts";
import { Button } from "@/components/ui/button";
import { Item, ItemActions, ItemContent, ItemGroup, ItemTitle } from "@/components/ui/item";
import { Spinner } from "@/components/ui/spinner";
import { ChevronRight, Icon } from "@/lib/ui/icons";
import { colors } from "@/lib/ui/theme";
import type { App, Apps, Author, Built, Change, Overview } from "./api";
import { Rollout } from "./rollout";
import { counted, healthOfAll, keepsApps } from "./spaces";
import { apps, has, space, turnTo } from "./state";
import {
  ago,
  authorOf,
  codeOf,
  comesTo,
  commitUrl,
  dated,
  done,
  flawUrl,
  goOf,
  listed,
  type Named,
  outdated,
  serviceOf,
  standing,
  type Supplier,
  suppliersOf,
  type Version,
  versionsOf,
} from "./versions";

/** How many changes are shown until the others are asked for. */
const SOME = 10;

/** What names a version. */
function Edition(props: { children: string }) {
  return (
    <Text class="select-text font-mono text-[13px] leading-[20px] font-medium text-foreground">{props.children}</Text>
  );
}

/** Who put a version, and from which code. */
function From(props: { by: Author }) {
  const job = () => (props.by.kind === "publisher" ? props.by : null);
  return (
    <View class="flex-row flex-wrap items-center gap-x-3">
      <Small>{authorOf(props.by)}</Small>
      <If when={job()}>
        {(ran) => (
          <>
            <Small>{codeOf(ran().code)}</Small>
            <If when={commitUrl(ran())} else={<Small class="font-mono">{ran().commit.slice(0, 7)}</Small>}>
              {(url) => <Out to={url()}>{ran().commit.slice(0, 7)}</Out>}
            </If>
          </>
        )}
      </If>
    </View>
  );
}

/** Leads to the page that links a repository to `app`, where a space has one. */
function LinkButton(props: { app: string | null; variant?: "outline" }) {
  return (
    <If when={has(space(), "link")}>
      <Button variant={props.variant ?? "default"} size="sm" onPress={() => turnTo("link", props.app)}>
        Link repository
      </Button>
    </If>
  );
}

/** Whose word it is, of a space whose members each keep the apps themselves. */
function Teller(props: { seen: Overview }) {
  const member = () => (space()?.assurance === "bft" ? space() : null);
  return (
    <If when={member()}>
      {(of) => (
        <>
          <If when={healthOfAll(of()).tone === "warn"}>
            <Status tone="warn">{healthOfAll(of()).word}</Status>
          </If>
          <Chip>{`Node ${props.seen.node.id}`}</Chip>
        </>
      )}
    </If>
  );
}

/** What the node knows of the space's apps, once it said. */
function Told(props: { seen: Overview; children: (apps: () => Apps) => JSX.Element }) {
  const keeps = () => {
    const of = space();
    return of !== null && keepsApps(props.seen, of);
  };
  return (
    <If
      when={apps()}
      else={
        <If when={!keeps()} else={<Spinner tint={colors.foreground} accessibilityLabel="Asking the node" />}>
          <Small>{`Not known to node ${props.seen.node.id}`}</Small>
        </If>
      }
    >
      {(all) => props.children(all)}
    </If>
  );
}

function AppRow(props: { of: Named; now: number }) {
  return (
    <Item
      variant="outline"
      size="sm"
      role="link"
      accessibilityLabel={props.of.name}
      onPress={() => turnTo("apps", props.of.name)}
      class="hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
    >
      <ItemContent>
        <View class="flex-row flex-wrap items-center gap-2">
          <ItemTitle>{props.of.name}</ItemTitle>
          <Status tone={standing(props.of.app).tone}>{standing(props.of.app).word}</Status>
          <If when={outdated(props.of.app)}>
            <Status tone="warn">Outdated Go</Status>
          </If>
          <If when={props.of.app.rollout !== null}>
            <Chip>Rollout</Chip>
          </If>
          <If when={props.of.app.tried.length > 0}>
            <Chip>{counted(props.of.app.tried.length, "candidate")}</Chip>
          </If>
        </View>
        <If when={props.of.since}>{(since) => <Small>{authorOf(since().by)}</Small>}</If>
      </ItemContent>
      <ItemActions>
        <View class="items-end">
          <If when={props.of.app.live}>{(live) => <Edition>{live()}</Edition>}</If>
          <If when={props.of.since}>{(since) => <Small>{ago(since().at, props.now)}</Small>}</If>
        </View>
        <Icon icon={ChevronRight} size={16} tint={colors.mutedForeground} />
      </ItemActions>
    </Item>
  );
}

export function AppsPage(props: { seen: Overview }) {
  return (
    <View class="gap-6 max-md:gap-4">
      <PageHeader title="Apps">
        <If when={apps()}>{(all) => <Chip>{counted(listed(all()).length, "app")}</Chip>}</If>
        <Teller seen={props.seen} />
        <LinkButton app={null} />
      </PageHeader>
      <Told seen={props.seen}>
        {(all) => (
          <If when={listed(all()).length > 0} else={<Small>No apps</Small>}>
            <ItemGroup class="gap-2">
              <Each of={listed(all())} key={({ name }) => name}>
                {(one) => <AppRow of={one()} now={props.seen.asOf} />}
              </Each>
            </ItemGroup>
          </If>
        )}
      </Told>
    </View>
  );
}

const STANDINGS = { live: "Live", rolling: "Rollout", candidate: "Candidate", previous: "Previous" } as const;

function VersionRow(props: { of: Version; now: number }) {
  return (
    <Item variant="outline" size="sm">
      <ItemContent>
        <View class="flex-row flex-wrap items-center gap-2">
          <Edition>{props.of.id}</Edition>
          <If when={props.of.standing === "live"} else={<Chip>{STANDINGS[props.of.standing]}</Chip>}>
            <Status tone="ok">{STANDINGS.live}</Status>
          </If>
        </View>
        <If when={props.of.put}>{(put) => <From by={put().by} />}</If>
      </ItemContent>
      <ItemActions>
        <If when={props.of.put}>{(put) => <Small>{ago(put().at, props.now)}</Small>}</If>
      </ItemActions>
    </Item>
  );
}

/** What the live version was built with, and which vulnerabilities that has. */
function Making(props: { of: Built }) {
  return (
    <Panel title="Build">
      <View class="gap-4">
        <Facts>
          <If when={props.of.go}>{(go) => <Fact label="Go" value={goOf(go())} />}</If>
          <If when={props.of.sdk}>{(sdk) => <Fact label="SDK" value={sdk()} />}</If>
          <If when={props.of.commit}>{(commit) => <Fact label="Commit" value={commit().slice(0, 7)} />}</If>
          <If when={props.of.go}>
            <Fact label="Vulnerabilities" value={props.of.flaws === null ? "Unknown" : `${props.of.flaws.length}`} />
          </If>
          <If when={props.of.fix}>{(fix) => <Fact label="Fixed in" value={goOf(fix())} />}</If>
        </Facts>
        <Each of={props.of.flaws ?? []} key={({ id }) => id}>
          {(flaw) => (
            <View class="flex-row flex-wrap items-center gap-x-3">
              <Out to={flawUrl(flaw().id)}>{flaw().id}</Out>
              <Small>{flaw().summary}</Small>
            </View>
          )}
        </Each>
      </View>
    </Panel>
  );
}

function SupplierEntry(props: { of: Supplier }) {
  return (
    <View role="group" accessibilityLabel={props.of.name} class="gap-3">
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-[14px] leading-[20px] font-medium text-foreground">{props.of.name}</Text>
        <Chip>{serviceOf(props.of)}</Chip>
      </View>
      <Each of={props.of.publishers} key={({ id }) => id}>
        {(publisher) => (
          <View class="rounded-lg border border-border px-4 py-3">
            <Facts>
              <If when={publisher().workflow !== null}>
                <Fact label="Code" value={codeOf(publisher().code)} />
              </If>
              <Fact label="Goes to" value={comesTo(publisher())} />
              <If when={publisher().workflow}>{(workflow) => <Fact label="Workflow" value={workflow()} />}</If>
              <Fact label="File bucket" value={publisher().bucket ?? "None"} />
            </Facts>
          </View>
        )}
      </Each>
    </View>
  );
}

function ChangeRow(props: { of: Change }) {
  return (
    <View class="flex-row items-start gap-4 border-t border-border py-3 max-md:flex-col max-md:gap-1">
      <View class="min-w-0 flex-1 gap-0.5">
        <View class="flex-row flex-wrap items-center gap-x-2">
          <Text class="text-[14px] leading-[20px] text-foreground">{done(props.of)}</Text>
          <Edition>{props.of.version}</Edition>
        </View>
        <From by={props.of.by} />
      </View>
      <Small class="tabular-nums">{dated(props.of.at)}</Small>
    </View>
  );
}

function History(props: { of: readonly Change[] }) {
  const whole = signal(false);
  const shown = () => (whole() ? props.of : props.of.slice(0, SOME));
  return (
    <Panel title="History">
      <View>
        <Each of={shown()} key="index">
          {(change) => <ChangeRow of={change()} />}
        </Each>
        <If when={shown().length < props.of.length}>
          <View class="flex-row border-t border-border pt-4">
            <Button variant="outline" size="sm" onPress={() => whole.set(true)}>
              {`Show all ${props.of.length}`}
            </Button>
          </View>
        </If>
      </View>
    </Panel>
  );
}

function Shown(props: { seen: Overview; name: string; app: App }) {
  const versions = computed(() => versionsOf(props.app));
  const suppliers = computed(() => suppliersOf(props.app));
  return (
    <>
      <PageHeader
        title={props.name}
        state={<Status tone={standing(props.app).tone}>{standing(props.app).word}</Status>}
      >
        <If when={outdated(props.app)}>
          <Status tone="warn">Outdated Go</Status>
        </If>
        <If when={props.app.live}>{(live) => <Chip>{live()}</Chip>}</If>
        <Teller seen={props.seen} />
      </PageHeader>
      <If when={space()}>{(of) => <Rollout space={of()} app={props.name} now={props.seen.asOf} />}</If>
      <Panel title="Versions">
        <If when={versions().length > 0} else={<Small>None</Small>}>
          <ItemGroup class="gap-2">
            <Each of={versions()} key={({ id }) => id}>
              {(version) => <VersionRow of={version()} now={props.seen.asOf} />}
            </Each>
          </ItemGroup>
        </If>
      </Panel>
      <If when={props.app.built}>{(built) => <Making of={built()} />}</If>
      <Panel
        title="Publishers"
        action={<LinkButton app={props.name} variant="outline" />}
      >
        <If when={suppliers().length > 0} else={<Small>None</Small>}>
          <View class="gap-6">
            <Each of={suppliers()} key={({ issuer, repository }) => `${issuer} ${repository}`}>
              {(supplier) => <SupplierEntry of={supplier()} />}
            </Each>
          </View>
        </If>
      </Panel>
      <If when={props.app.history.length > 0}>
        <History of={props.app.history} />
      </If>
    </>
  );
}

export function AppPage(props: { seen: Overview; name: string }) {
  return (
    <View class="gap-6 max-md:gap-4">
      <Told seen={props.seen}>
        {(all) => (
          <If when={all()[props.name]} else={<Small>{`No app ${props.name}`}</Small>}>
            {(app) => <Shown seen={props.seen} name={props.name} app={app()} />}
          </If>
        )}
      </Told>
    </View>
  );
}
