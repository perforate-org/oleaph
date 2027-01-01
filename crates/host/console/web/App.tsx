import "./fonts/geist-sans-latin-400-normal.woff2";
import "./fonts/geist-sans-latin-500-normal.woff2";
import "./fonts/geist-sans-latin-600-normal.woff2";
import "./fonts/geist-mono-latin-400-normal.woff2";
import "./fonts/geist-mono-latin-500-normal.woff2";

import { mount, Scroll, View } from "nsh";
import { Head } from "nsh/web";

import { Small } from "@/components/console/parts";
import { Shell } from "@/components/console/shell";
import { Toaster } from "@/components/ui/toast";
import type { Overview } from "@/features/api";
import { AppPage, AppsPage } from "@/features/apps";
import { NodesPage, ShardsPage } from "@/features/cluster";
import { CommitteePage } from "@/features/committee";
import { Away, Opening, SignIn } from "@/features/entry";
import { EventsPage } from "@/features/events";
import { GitHubPage } from "@/features/github";
import { GraphPage } from "@/features/graph";
import { LinkPage } from "@/features/linking";
import { LogsPage } from "@/features/logs";
import { OverviewPage } from "@/features/overview";
import { app, look, OF_CLUSTER, overview, page, session, space } from "@/features/state";

function why(): string {
  const now = session();
  return now.state === "out" || now.state === "away" ? now.why : "";
}

/** Before the browser is let in. */
function Entry() {
  return (
    <Scroll class="flex-1 bg-sidebar">
      <View web={{ element: "main" }} class="min-h-full flex-1 items-center justify-center p-4">
        <If when={session().state === "opening"}>
          <Opening />
        </If>
        <If when={session().state === "out"}>
          <SignIn why={why()} />
        </If>
        <If when={session().state === "away"}>
          <Away why={why()} />
        </If>
      </View>
    </Scroll>
  );
}

/** The page that is open. */
function Shown(props: { seen: Overview }) {
  return (
    <>
      <If when={page() === "nodes"}>
        <NodesPage seen={props.seen} />
      </If>
      <If when={page() === "shards"}>
        <ShardsPage seen={props.seen} />
      </If>
      <If when={page() === "events"}>
        <EventsPage />
      </If>
      <If when={page() === "github"}>
        <GitHubPage seen={props.seen} />
      </If>
      <If when={!OF_CLUSTER.includes(page())}>
        <If when={space()} else={<Small>No spaces</Small>}>
          {(shown) => (
            <>
              <If when={page() === "overview"}>
                <OverviewPage space={shown()} />
              </If>
              <If when={page() === "graph"}>
                <GraphPage />
              </If>
              <If when={page() === "logs"}>
                <LogsPage />
              </If>
              <If when={page() === "committee"}>
                <CommitteePage seen={props.seen} space={shown()} />
              </If>
              <If when={page() === "apps"}>
                <If when={app()} else={<AppsPage seen={props.seen} />}>
                  {(name) => <AppPage seen={props.seen} name={name()} />}
                </If>
              </If>
              <If when={page() === "link"}>
                <LinkPage space={shown()} app={app()} />
              </If>
            </>
          )}
        </If>
      </If>
    </>
  );
}

function App() {
  return (
    <>
      <Head title="Oleaph console" lang="en" />
      <If when={session().state === "in"} else={<Entry />}>
        <Shell>
          <If when={overview()}>{(seen) => <Shown seen={seen()} />}</If>
        </Shell>
      </If>
      <Toaster />
    </>
  );
}

mount(App);
void look();
