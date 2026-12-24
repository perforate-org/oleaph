# @oleaph/data

The types of keys and values, and the maps they make, that an app
(`@oleaph/app`) and a client (`@oleaph/client`) share. They lie as the
crate `oleaph-data` lays them out: `../tests/layout.json` holds the bytes
both check.

```ts
import { defineMap, t } from "@oleaph/data";

type User = { name: string; joined: string };

export const scores = defineMap("scores", t.tuple(t.text, t.u32), t.i64);
export const users = defineMap("users", t.text, t.json<User>());
```

| type | in TypeScript | key | value |
| --- | --- | --- | --- |
| `t.text` | `string` | yes | yes |
| `t.bytes` | `Uint8Array` | yes | yes |
| `t.bool` | `boolean` | yes | yes |
| `t.u8` `u16` `u32`, `t.i8` `i16` `i32` | `number` | yes | yes |
| `t.u64` `u128`, `t.i64` `i128` | `bigint` | yes | yes |
| `t.json<T>()` | `T` | no | yes |
| `t.tuple(...)` | a tuple | yes | no |
| `t.nodeId` | `NodeId` | yes | no |
| `t.raw` | `Uint8Array` | whole keys only | no |

Keys sort as their values do, a tuple by its first part, then its second, and
on.
