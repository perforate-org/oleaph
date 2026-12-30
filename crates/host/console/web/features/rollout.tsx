// A version of an app on its way to everybody: how far it is, whom it failed, and what may be done with it.
import { signal, Text, View } from "nsh";

import { Bar, Fact, Facts, Panel, Status } from "@/components/console/parts";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import type { Rollout as Way, Word } from "./api";
import type { Space } from "./spaces";
import { going, nextOf, people, type Stage, stagesOf, when } from "./stages";
import { apps, steer } from "./state";

function StageMark(props: { of: Stage }) {
  return (
    <View class="min-w-0 flex-1">
      <Bar part={props.of.part} />
      <Text
        class={`text-[13px] leading-[20px] tabular-nums ${props.of.place === "current" ? "font-medium text-foreground" : "text-muted-foreground"}`}
      >
        {props.of.label}
      </Text>
      <Text class="text-[12px] leading-[16px] text-muted-foreground">{props.of.note}</Text>
    </View>
  );
}

interface ShownProps {
  readonly way: Way;
  readonly now: number;
  /** Has `word` done. */
  readonly onSay: (word: Word) => void;
  readonly busy: boolean;
}

/** What may be done with the version. */
function Words(props: ShownProps) {
  /** Whether to stop it was asked for, and not yet confirmed. */
  const stopping = signal(false);
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <If
        when={stopping()}
        else={
          <>
            <Button size="sm" disabled={props.busy} onPress={() => props.onSay({ next: props.way.at })}>
              {`Go to ${nextOf(props.way)}`}
            </Button>
            <Button
              variant="outline"
              size="sm"
              disabled={props.busy}
              onPress={() => props.onSay(props.way.over === null ? "resume" : "hold")}
            >
              {props.way.over === null ? "Resume" : "Hold"}
            </Button>
            <Button variant="outline" size="sm" disabled={props.busy} onPress={() => stopping.set(true)}>
              Abort
            </Button>
          </>
        }
      >
        <Button
          variant="destructive"
          size="sm"
          disabled={props.busy}
          onPress={() => {
            stopping.set(false);
            props.onSay("abort");
          }}
        >
          {`Abort ${props.way.version}`}
        </Button>
        <Button variant="outline" size="sm" onPress={() => stopping.set(false)}>
          Cancel
        </Button>
      </If>
    </View>
  );
}

function Shown(props: ShownProps) {
  const inShadow = () => props.way.steps[props.way.at]?.share === 0;
  return (
    <View class="gap-5">
      <View class="flex-row gap-1.5">
        <Each of={stagesOf(props.way, props.now)} key={({ label }) => label}>
          {(stage) => <StageMark of={stage()} />}
        </Each>
      </View>
      <Facts>
        <Fact label="Version" value={props.way.version} />
        <Fact label={`Goes to ${nextOf(props.way)}`} value={when(props.way, props.now)} />
        <Fact label="Failed by this version" value={people(inShadow() ? props.way.failed.shadow : props.way.failed.new)} />
        <Fact label="Failed by live version" value={people(props.way.failed.old)} />
      </Facts>
      <Words {...props} />
    </View>
  );
}

/** The version of `app` on its way, if one is. */
export function Rollout(props: { space: Space; app: string; now: number }) {
  const refused = signal<string | null>(null);
  const busy = signal(false);
  const way = () => apps()?.[props.app]?.rollout ?? null;
  const say = async (turn: number, word: Word) => {
    busy.set(true);
    refused.set(null);
    const answer = await steer({ space: props.space.name, app: props.app, turn, word });
    refused.set(answer.state === "refused" ? answer.why : null);
    busy.set(false);
  };
  return (
    <>
      <If when={way()}>
        {(shown) => (
          <Panel title="Rollout" action={<Status tone={going(shown()).tone}>{going(shown()).word}</Status>}>
            <Shown way={shown()} now={props.now} busy={busy()} onSay={(word) => void say(shown().turn, word)} />
          </Panel>
        )}
      </If>
      <If when={refused()}>
        {(why) => (
          <Alert variant="destructive" class="w-full rounded-lg">
            <AlertTitle>Rollout not changed</AlertTitle>
            <AlertDescription>{why()}</AlertDescription>
          </Alert>
        )}
      </If>
    </>
  );
}
