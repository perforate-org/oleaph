// Linking a repository to an app, so that its CI jobs put the app's versions.
import { computed, signal, Text, View } from "nsh";

import { Ask, Chip, FileCard, PageHeader, Panel, Refusal, Small, Status, Step } from "@/components/console/parts";
import { Button } from "@/components/ui/button";
import { Field, FieldLabel } from "@/components/ui/field";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import type { Linked, Picked, Wish } from "./api";
import { calledOf, named, offered, visibilityOf } from "./repositories";
import type { Space } from "./spaces";
import { asked as wanted, github, link, pick, turnTo } from "./state";
import { type Asked, BLANK, wished } from "./wish";

const ROW = "flex-row gap-4 max-md:flex-col";

const PLACES = { new: "New file", added: "Add to the end" } as const;

/** What is left to do once `app` is linked. */
function Left(props: { app: string; linked: Linked }) {
  return (
    <>
      <PageHeader title={props.app} state={<Status tone="ok">Linked</Status>} />
      <Panel title="Next">
        <View class="gap-6">
          <Step at={1} title="Add to the repository">
            <View class="gap-3">
              <Each of={props.linked.files} key={({ path }) => path}>
                {(file) => <FileCard path={file().path} place={PLACES[file().place]} text={file().text} />}
              </Each>
            </View>
          </Step>
          <Step at={2} title="Commit and push" />
        </View>
      </Panel>
      <View class="flex-row">
        <Button onPress={() => turnTo("apps", props.app)}>{`Open ${props.app}`}</Button>
      </View>
    </>
  );
}

/** Those of the node's GitHub App that may be meant by what was typed. */
function Offers(props: { all: readonly Picked[]; typed: string; onChoose: (url: string) => void }) {
  const offers = computed(() => offered(props.all, props.typed));
  return (
    <If when={offers().some.length > 0}>
      <View role="group" accessibilityLabel="Repositories" class="rounded-lg border border-border p-1">
        <Each of={offers().some} key={({ url }) => url}>
          {(one) => (
            <View
              role="button"
              accessibilityLabel={calledOf(one())}
              onPress={() => props.onChoose(one().url)}
              class="min-h-9 flex-row items-center gap-2 rounded-md px-2 hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring max-md:min-h-11"
            >
              <Text class="min-w-0 truncate text-[14px] leading-[20px] text-foreground">{calledOf(one())}</Text>
              <Chip>{visibilityOf(one())}</Chip>
            </View>
          )}
        </Each>
        <If when={offers().more > 0}>
          <Small class="px-2 py-1.5">{`${offers().more} more`}</Small>
        </If>
      </View>
    </If>
  );
}

/** Where the offers come from, or how to have some. */
function Source() {
  const app = () => {
    const now = github();
    return now?.state === "told" && now.app !== null;
  };
  return (
    <Button variant="outline" size="sm" onPress={() => (app() ? pick() : turnTo("github"))}>
      {app() ? "Choose at GitHub" : "Connect GitHub"}
    </Button>
  );
}

export function LinkPage(props: { space: Space; app: string | null }) {
  const asked = signal<Asked>({ ...BLANK, app: props.app ?? "", repository: wanted() });
  const all = () => {
    const now = github();
    return now?.state === "told" ? now.repositories : [];
  };
  /** Whether the node reads the repository by its GitHub App, and needs no token. */
  const isRead = () => named(all(), asked().repository) !== null;
  const refused = signal<string | null>(null);
  const linked = signal<{ readonly app: string; readonly linked: Linked } | null>(null);
  const wish = computed<Wish | null>(() => wished(props.space, isRead() ? { ...asked(), token: "" } : asked()));
  const change = (more: Partial<Asked>) => asked.set({ ...asked(), ...more });
  const submit = async () => {
    const now = wish();
    if (now === null) {
      return;
    }
    refused.set(null);
    const answer = await link(now);
    if (answer.state === "linked") {
      linked.set({ app: now.app, linked: answer.linked });
    } else {
      refused.set(answer.why);
    }
  };
  return (
    <View class="gap-6 max-md:gap-4">
      <If
        when={linked()}
        else={
          <>
            <PageHeader title="Link repository" />
            <Panel title="Repository" action={<Source />}>
              <View class="gap-4">
                <Ask
                  label="URL"
                  value={asked().repository}
                  onChange={(repository) => change({ repository })}
                  hint="https://github.com/me/shop"
                />
                <Offers all={all()} typed={asked().repository} onChoose={(repository) => change({ repository })} />
                <View class={ROW}>
                  <Ask label="Branch" value={asked().branch} onChange={(branch) => change({ branch })} hint="Default branch" />
                  <If when={!isRead()}>
                    <Ask
                      label="Access token"
                      value={asked().token}
                      onChange={(token) => change({ token })}
                      hint="Private repositories only"
                      secret
                    />
                  </If>
                </View>
                <Ask
                  label="Build command"
                  value={asked().build}
                  onChange={(build) => change({ build })}
                  hint="npm ci && npm run build"
                />
              </View>
            </Panel>
            <Panel title="App">
              <View class="gap-4">
                <View class={ROW}>
                  <Ask label="Name" value={asked().app} onChange={(app) => change({ app })} hint="shop" />
                  <Ask label="File bucket" value={asked().bucket} onChange={(bucket) => change({ bucket })} hint="None" />
                </View>
                <Ask
                  label="Cluster URL"
                  value={asked().node}
                  onChange={(node) => change({ node })}
                  hint="https://db.example.com"
                />
                <Field>
                  <FieldLabel>New versions</FieldLabel>
                  <Tabs
                    value={asked().publishing}
                    onValueChange={(to) => change({ publishing: to === "candidate" ? "candidate" : "live" })}
                  >
                    <TabsList>
                      <TabsTrigger value="live">Go live</TabsTrigger>
                      <TabsTrigger value="candidate">Wait as candidates</TabsTrigger>
                    </TabsList>
                  </Tabs>
                </Field>
              </View>
            </Panel>
            <If when={refused()}>
              {(why) => <Refusal title="Not linked" why={why()} />}
            </If>
            <View class="flex-row">
              <Button disabled={wish() === null} onPress={submit}>
                Link
              </Button>
            </View>
          </>
        }
      >
        {(done) => <Left app={done().app} linked={done().linked} />}
      </If>
    </View>
  );
}
