// Linking a repository to an app, so that its CI jobs put the app's versions.
import { computed, signal, View } from "nsh";

import { FileCard, PageHeader, Panel, Status, Step } from "@/components/console/parts";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Field, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import type { Linked, Wish } from "./api";
import type { Space } from "./spaces";
import { link, turnTo } from "./state";
import { type Asked, BLANK, wished } from "./wish";

interface AskProps {
  readonly label: string;
  readonly value: string;
  readonly onChange: (value: string) => void;
  /** What it is unless told, or how it looks. */
  readonly hint: string;
  readonly secret?: true;
}

/** Asks for a line of text. */
function Ask(props: AskProps) {
  return (
    <Field class="min-w-0 flex-1 basis-0 max-md:basis-auto">
      <FieldLabel>{props.label}</FieldLabel>
      <Input
        value={props.value}
        onValueChange={props.onChange}
        placeholder={props.hint}
        masked={props.secret}
        autoComplete="off"
        autoCapitalize="none"
        autoCorrect={false}
      />
    </Field>
  );
}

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

export function LinkPage(props: { space: Space; app: string | null }) {
  const asked = signal<Asked>({ ...BLANK, app: props.app ?? "" });
  const refused = signal<string | null>(null);
  const linked = signal<{ readonly app: string; readonly linked: Linked } | null>(null);
  const wish = computed<Wish | null>(() => wished(props.space, asked()));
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
            <Panel title="Repository">
              <View class="gap-4">
                <Ask
                  label="URL"
                  value={asked().repository}
                  onChange={(repository) => change({ repository })}
                  hint="https://github.com/me/shop"
                />
                <View class={ROW}>
                  <Ask label="Branch" value={asked().branch} onChange={(branch) => change({ branch })} hint="Default branch" />
                  <Ask
                    label="Access token"
                    value={asked().token}
                    onChange={(token) => change({ token })}
                    hint="Private repositories only"
                    secret
                  />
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
              {(why) => (
                <Alert variant="destructive" class="w-full rounded-lg">
                  <AlertTitle>Not linked</AlertTitle>
                  <AlertDescription>{why()}</AlertDescription>
                </Alert>
              )}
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
