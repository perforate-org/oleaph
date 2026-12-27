// What an operator has to know before anything else on the page.
import { View } from "nsh";

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import type { Trouble } from "@/features/nodes";
import * as glyphs from "./icons";
import { Fact } from "./parts";

export function Warning(props: { of: Trouble | null }) {
  return (
    <If when={props.of}>
      {(trouble) => (
        <Alert
          variant={trouble().tone === "bad" ? "destructive" : "default"}
          icon={trouble().tone === "bad" ? glyphs.stop : glyphs.warn}
          class="w-full rounded-lg"
        >
          <AlertTitle>{trouble().title}</AlertTitle>
          <AlertDescription>
            <View class="mt-2 flex-row flex-wrap gap-x-8 gap-y-3">
              <Each of={trouble().facts} key={({ label }) => label}>
                {(fact) => <Fact label={fact().label} value={fact().value} />}
              </Each>
            </View>
          </AlertDescription>
        </Alert>
      )}
    </If>
  );
}
