// What the console shows until it can show the node.
import { Text, View } from "nsh";

import { PageTitle, Small } from "@/components/console/parts";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Spinner } from "@/components/ui/spinner";
import { colors } from "@/lib/ui/theme";
import { look } from "./state";

const LINK = "oleaph console <dir>";

/** To a browser that is no operator's. */
export function SignIn(props: { why: string }) {
  return (
    <Card class="w-full max-w-[440px] rounded-xl">
      <CardContent class="gap-4">
        <PageTitle>Sign in</PageTitle>
        <Text class="text-[14px] leading-[20px] text-foreground">
          On the machine of this node, run this with the node's directory, and open the link it prints in this browser.
        </Text>
        <View class="rounded-lg bg-muted px-4 py-2.5">
          <Text class="select-text font-mono text-[13px] leading-[20px] text-foreground">{LINK}</Text>
        </View>
        <Small>The link is good once, for ten minutes. This browser then stays signed in with a key of its own.</Small>
        <Small>{`The node said: ${props.why}`}</Small>
      </CardContent>
    </Card>
  );
}

/** Of a node that has not answered yet. */
export function Away(props: { why: string }) {
  return (
    <Card class="w-full max-w-[440px] rounded-xl">
      <CardContent class="gap-4">
        <PageTitle>This node does not answer</PageTitle>
        <Text class="text-[14px] leading-[20px] text-foreground">
          The console asks again every few seconds. Other nodes serve a console of their own if they run with --console.
        </Text>
        <Small>{props.why}</Small>
        <Button variant="outline" onPress={look}>
          Ask now
        </Button>
      </CardContent>
    </Card>
  );
}

export function Opening() {
  return <Spinner size="lg" tint={colors.foreground} accessibilityLabel="Asking the node" />;
}
