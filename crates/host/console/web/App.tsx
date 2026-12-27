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
import { Away, Opening, SignIn } from "@/features/entry";
import { OverviewPage } from "@/features/overview";
import { look, session, space } from "@/features/state";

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

function App() {
  return (
    <>
      <Head title="Oleaph console" lang="en" />
      <If when={session().state === "in"} else={<Entry />}>
        <Shell title="Overview">
          <If when={space()} else={<Small>This node knows no space yet.</Small>}>
            {(shown) => <OverviewPage space={shown()} />}
          </If>
        </Shell>
      </If>
      <Toaster />
    </>
  );
}

mount(App);
void look();
