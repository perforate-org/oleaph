# @oleaph/data

The types of keys and values, and the maps they make, that an app
(`@oleaph/app`) and a client (`@oleaph/client`) share. They lie as the
crate `oleaph-data` lays them out: `../tests/layout.json` holds the bytes
both check.

```ts
import { Map, keys, values } from "@oleaph/data";

export const scores = Map.named("scores", keys.tuple(keys.text, keys.u32), values.i64);
```
