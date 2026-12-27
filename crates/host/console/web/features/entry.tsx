// What the console shows until it can show the node.
import { type JSX, Text, View } from "nsh";

import { Chip, Copyable, PageTitle } from "@/components/console/parts";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Spinner } from "@/components/ui/spinner";
import { colors } from "@/lib/ui/theme";
import { look } from "./state";

const LINK = "oleaph console <dir>";

/** Why the node refused, if it is not plain from the rest. */
function Why(props: { why: string }) {
  return (
    <If when={props.why !== ""}>
      <Text role="alert" class="text-[13px] leading-[20px] text-destructive">
        {props.why}
      </Text>
    </If>
  );
}

function Step(props: { at: number; title: string; children?: JSX.Element }) {
  return (
    <View class="flex-row gap-3">
      <View class="size-6 items-center justify-center rounded-full border border-border">
        <Text class="text-[12px] leading-[16px] font-medium tabular-nums text-foreground">{props.at}</Text>
      </View>
      <View class="min-w-0 flex-1 gap-2">
        <Text class="text-[14px] leading-[24px] font-medium text-foreground">{props.title}</Text>
        {props.children}
      </View>
    </View>
  );
}

/** To a browser that is no operator's. */
export function SignIn(props: { why: string }) {
  return (
    <Card class="w-full max-w-[440px] rounded-xl">
      <CardContent class="gap-5">
        <PageTitle>Sign in</PageTitle>
        <Why why={props.why} />
        <Step at={1} title="Make a link on the node's machine">
          <Copyable title="Terminal" code={LINK} />
        </Step>
        <Step at={2} title="Open the link in this browser">
          <View class="flex-row flex-wrap gap-2">
            <Chip>Valid 10 minutes</Chip>
            <Chip>Single use</Chip>
          </View>
        </Step>
      </CardContent>
    </Card>
  );
}

/** Of a node that has not answered yet. */
export function Away(props: { why: string }) {
  return (
    <Card class="w-full max-w-[440px] rounded-xl">
      <CardContent class="gap-4">
        <PageTitle>No response</PageTitle>
        <Why why={props.why} />
        <Button variant="outline" onPress={look}>
          Retry
        </Button>
      </CardContent>
    </Card>
  );
}

export function Opening() {
  return <Spinner size="lg" tint={colors.foreground} accessibilityLabel="Asking the node" />;
}
