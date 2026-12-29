// The node's GitHub App: how it comes to be, and the repositories that it reads.
import { signal, View } from "nsh";

import { Ask, Chip, Fact, Facts, PageHeader, Panel, Refusal, Small, Status } from "@/components/console/parts";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Item, ItemActions, ItemContent, ItemGroup, ItemTitle } from "@/components/ui/item";
import { Spinner } from "@/components/ui/spinner";
import { ChevronRight, Icon } from "@/lib/ui/icons";
import { colors } from "@/lib/ui/theme";
import type { GitHub, Overview, Picked } from "./api";
import { calledOf, visibilityOf } from "./repositories";
import { counted } from "./spaces";
import { connect, disconnect, github, has, linkTo, pick, reconnect, space } from "./state";

/** All that the app is let do at GitHub. */
const ACCESS = "Metadata, read-only";

/** One of the repositories, which a press links where that can be done. */
function RepositoryRow(props: { of: Picked }) {
  const links = () => has(space(), "link");
  return (
    <Item
      variant="outline"
      size="sm"
      role={links() ? "link" : undefined}
      accessibilityLabel={calledOf(props.of)}
      onPress={links() ? () => linkTo(props.of.url) : undefined}
      class={links() ? "hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring" : ""}
    >
      <ItemContent>
        <View class="flex-row flex-wrap items-center gap-2">
          <ItemTitle>{calledOf(props.of)}</ItemTitle>
          <Chip>{visibilityOf(props.of)}</Chip>
        </View>
      </ItemContent>
      <If when={links()}>
        <ItemActions>
          <Icon icon={ChevronRight} size={16} tint={colors.mutedForeground} />
        </ItemActions>
      </If>
    </Item>
  );
}

/** Before there is an app. */
function Connect() {
  const organization = signal("");
  const refused = signal<string | null>(null);
  return (
    <>
      <Panel title="GitHub App">
        <View class="gap-4">
          <Facts>
            <Fact label="Access" value={ACCESS} />
          </Facts>
          <Ask label="Organization" value={organization()} onChange={(to) => organization.set(to)} hint="None: your own account" />
          <View class="flex-row">
            <Button onPress={async () => refused.set(await connect(organization()))}>Connect GitHub</Button>
          </View>
        </View>
      </Panel>
      <If when={refused()}>{(why) => <Refusal title="Not connected" why={why()} />}</If>
    </>
  );
}

/** Has the node forget its app, once that is confirmed. */
function Disconnect() {
  return (
    <AlertDialog onAction={(id) => (id === "disconnect" ? disconnect() : undefined)}>
      <AlertDialogTrigger variant="outline" size="sm">
        Disconnect
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Disconnect GitHub?</AlertDialogTitle>
          <AlertDialogDescription>Linked repositories stay linked. The app stays at GitHub until you delete it there.</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogAction id="disconnect" role="destructive">
            Disconnect
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

function Connected(props: { name: string; repositories: readonly Picked[] }) {
  return (
    <>
      <Panel title="GitHub App" action={<Disconnect />}>
        <Facts>
          <Fact label="Name" value={props.name} />
          <Fact label="Access" value={ACCESS} />
        </Facts>
      </Panel>
      <Panel
        title="Repositories"
        action={
          <Button variant={props.repositories.length > 0 ? "outline" : "default"} size="sm" onPress={pick}>
            Choose at GitHub
          </Button>
        }
      >
        <If when={props.repositories.length > 0} else={<Small>None</Small>}>
          <ItemGroup class="gap-2">
            <Each of={props.repositories} key={({ url }) => url}>
              {(one) => <RepositoryRow of={one()} />}
            </Each>
          </ItemGroup>
        </If>
      </Panel>
    </>
  );
}

export function GitHubPage(props: { seen: Overview }) {
  const told = (): GitHub | null => {
    const now = github();
    return now?.state === "told" ? now : null;
  };
  /** Why the node did not do as asked, and whether that was to take an app. */
  const wrong = () => {
    const now = github();
    return now === null || now.state === "told" ? null : now;
  };
  const isFor = () => told()?.app ?? null;
  return (
    <View class="gap-6 max-md:gap-4">
      <PageHeader
        title="GitHub"
        state={
          <If when={told()}>
            <Status tone={isFor() === null ? "none" : "ok"}>{isFor() === null ? "Not connected" : "Connected"}</Status>
          </If>
        }
      >
        <If when={isFor()}>
          <Chip>{counted(told()?.repositories.length ?? 0, "repository", "repositories")}</Chip>
        </If>
        <Chip>{`Node ${props.seen.node.id}`}</Chip>
      </PageHeader>
      <If when={github() === null}>
        <Spinner tint={colors.foreground} accessibilityLabel="Asking GitHub" />
      </If>
      <If when={wrong()}>
        {(now) => (
          <>
            <Refusal title={now().state === "refused" ? "Not connected" : "No answer from GitHub"} why={now().why} />
            <View class="flex-row gap-2">
              <Button size="sm" onPress={reconnect}>
                {now().state === "refused" ? "Start again" : "Try again"}
              </Button>
              <If when={now().state === "failed"}>
                <Disconnect />
              </If>
            </View>
          </>
        )}
      </If>
      <If when={told()}>
        <If when={isFor()} else={<Connect />}>
          {(app) => <Connected name={app().name} repositories={told()?.repositories ?? []} />}
        </If>
      </If>
    </View>
  );
}
