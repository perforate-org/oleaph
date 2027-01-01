# `results`: kept results of an app's functions

Is a call ever given a result that is not what the function would come to on the data the call sees?

A node keeps the results of the functions that an app names (`Cache`), and gives them to later
calls. It drops a result as soon as something that the function read changes. A function may use the
result of another one.

The model is [`results.qnt`](results.qnt), and the code that it is of is in
[`oleaph-watches`](../../crates/shard/watches/src/lib.rs).

A result may also be made from what several shards hold. No shard can drop that as it changes, so a
node that runs a call across shards keeps such results itself, and asks the shards whether they are
right. The model is [`across.qnt`](across.qnt), and the code that it is of is in
[`oleaph-client`](../../crates/access/client/src/shards/results.rs) and
[`oleaph-live`](../../crates/access/client/live/src/worked.rs).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `exact` | a call is given what the function comes to on the version and at the moment that the call sees |
| `current` | whatever is kept would be right for a call that began now |
| `exact` of `across.qnt` | a call is answered as if it had worked the result out by itself, on what there was at the one moment that it committed at |

## Rules behind this

- A result is dropped in the step that applies the write. So one that is kept stands for every
  version from its own up to the newest, and only for calls that see no older one.
- A call that computes while the data changes gets its result, but the node keeps it only if it
  remembers all changes since, and none touches what was read. Otherwise an old result would arrive
  late and stay.
- A value may go at a set time. So a result notes the moment it was computed at, and the moment that
  the first of its values goes. It is given only to calls between the two. The first of them matters
  too: a call that began before a value went still sees it.
- A result that was made from another one notes what that came to, not what that read. Whoever asks
  for it asks for the other first, and compares. If the other comes to the same as before, the
  result stands. The code does so for up to 32 others. A result that was made from more notes what
  they read instead, so that few have to be looked at.
- A call that asks for a result that another one is working out may wait for it. It is given what
  that comes to only if it sees the same version, and what is kept otherwise. The model knows no such
  wait: there the second call works it out itself, on the same version, and comes to the same.
- A replica that is sent a whole state does not learn what changed. It drops everything.
- Each version of the app has its own results.

Any result may be dropped at any time, so the model says nothing about which one makes room.

Instance `two` has two calls, two keys, two functions of which one uses the other, four changes,
three moments and two new versions of the app.

## Rules for several shards

- A call takes the result that is kept without asking whether it is right. It commits, and then the
  node asks each shard once whether what the result was made from is still the same. If so, the
  result was right as the call committed too: it was made before, and it stood after.
- A result notes all that was read for it here, also for the others that it was made from: whether
  they come to the same is not looked at.
- To ask before the commit would not do: something could change in between.
- If something changed, the call runs again. After two times it does without kept results, so one
  that somebody writes to all the while still ends.
